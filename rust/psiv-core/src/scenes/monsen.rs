//! Tallas's rescue under Monsen (issue #81): his mother's two talks, the fall
//! into the crevice and the walk home after the Fract Ooze.
//!
//! Record: `docs/scenes/140_TallasRescue.md`. Every body was read from the US
//! image through its `EventPtrs` slot; the clone's labels are navigation only.

use crate::scene::{ActorRef, SceneOp};
use crate::scene_presentation::PresentationOp;
use crate::scenes::{scene, set_event_flag, standard};

/// `$C300 + 2 * $40`: Tallas's object on `MonsenCave`, `$C380`.
const TALLAS: usize = 2;
/// `FieldObj_Tallas`, walking to his `dest` words.
const TALLAS_ROUTINE: u16 = 0x2FC;
/// `MusicID_InTheCave`.
const MUSIC_IN_THE_CAVE: u8 = 0x8A;

/// `Field_Obj_Secondary`, the mother on `MonsenHouse4`, turns to the leader.
const FACE_MOTHER: SceneOp = SceneOp::FaceOppositeOf {
    actor: ActorRef::Npc(0),
    of: ActorRef::PartyMember(0),
};

/// `lea ($FFFFC380).w, a4 / move.w #x, d0 / move.w #y, d1 / jsr
/// Event_MoveSingleObject`.
const fn tallas_walks(x: i32, y: i32) -> SceneOp {
    SceneOp::MoveActorTo {
        actor: ActorRef::Npc(TALLAS),
        x,
        y,
        wait: true,
    }
}

scene! {
    /// `$007A`, `Event_TallasMom`, retail `$072AD0..$072AF5`
    /// (`ps4.asm:152536-152545`): she asks the party to find him and sets
    /// `EventFlag_TallasMother` (`$2D`), which `MapDataMan_MonsenSign` reads to
    /// take the danger sign off the crevice.
    TALLAS_MOM = "Event_TallasMom", 0x007A, [FACE_MOTHER, standard(0x2D), set_event_flag(0x2D)];

    /// `$007B`, `Event_TallasMomAfterRescue`, retail `$072AF6..$072B1B`
    /// (`ps4.asm:152546-152555`): her thanks, `EventFlag_AfterCrevice` (`$3C`).
    TALLAS_MOM_AFTER_RESCUE = "Event_TallasMomAfterRescue", 0x007B, [FACE_MOTHER, standard(0x2E), set_event_flag(0x3C)];

    /// `$007C`, `Event_InsideMonsenHole`, retail `$072B1C..$072B2B`
    /// (`ps4.asm:152556-152560`): the party's line on landing, then
    /// `EventFlag_InsideCave` (`$2E`), which ends map trigger `$71`.
    INSIDE_MONSEN_HOLE = "Event_InsideMonsenHole", 0x007C, [standard(0x24), set_event_flag(0x2E)];

    /// `$007E`, `Event_TallasRescued`, retail `$072B52..$072C07`
    /// (`ps4.asm:152571-152611`): after the Fract Ooze Tallas speaks, takes
    /// `FieldObj_Tallas` and walks out by the way the record gives, and his slot
    /// is cleared. The saved music goes back to the cave's and
    /// `EventFlag_TallasSaved` (`$3E`) ends map trigger `$72`.
    TALLAS_RESCUED = "Event_TallasRescued", 0x007E, [
        standard(0x27),
        // `move.w #$2FC, (a4)`, then the one-object frame.
        SceneOp::SetObjectRoutine {
            npc_index: TALLAS,
            routine: TALLAS_ROUTINE,
        },
        SceneOp::Presentation {
            op: PresentationOp::RebuildSprites,
        },
        SceneOp::WaitFrames { frames: 1 },
        // The first two calls name the same spot; the second returns after
        // one frame of the routine, which the runner's arrival takes no frame
        // for. The record says so.
        tallas_walks(0x610, 0x2D0),
        tallas_walks(0x610, 0x2D0),
        tallas_walks(0x610, 0x320),
        tallas_walks(0x670, 0x320),
        tallas_walks(0x670, 0x300),
        tallas_walks(0x5F0, 0x300),
        tallas_walks(0x5F0, 0x390),
        // `clr.w (a4)`.
        SceneOp::DespawnNpc {
            npc_index: TALLAS,
            count: 1,
        },
        SceneOp::SetSavedMusic {
            id: MUSIC_IN_THE_CAVE,
        },
        set_event_flag(0x3E),

    ];
}
