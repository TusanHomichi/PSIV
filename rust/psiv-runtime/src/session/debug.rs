//! Test and certification fixtures: sessions that start from a hand-built
//! state, in the runtime, so no shell ever needs a mutable runtime for one.
//!
//! Every fixture here builds from `Runtime::new_game` — the retail initializer
//! — and then applies explicit flag, party, position and object edits, because
//! a fixture that invents its own banks rots the moment the opening's triggers
//! or the new-game state change (#44). The selectors that *choose* a fixture
//! stay in the shell (`PSIV_DEBUG_CAMP`, `PSIV_DEBUG_EVENT`, the battle
//! selectors); the state they need is here.
//!
//! Nothing in this module is a product path: it is not reachable from
//! [`Session::frame`], and the tests that use it are named fixtures throughout.

use psiv_core::{
    Cell, CharId, Direction, Flag, GameState, RetailLocation, RetailSave, StepFrames, WanderState,
};
use psiv_data::GameData;

use crate::events::BattleTimeline;
use crate::{Runtime, Session};

use super::battle::BattleMode;
use super::{BattleFrame, BattleStart};

/// Tape 36's three debug capture points within the camp travel menu.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TelepipeMode {
    /// Leave the town list open.
    Towns,
    /// Select the destination and leave the confirmation visible.
    Message,
    /// Acknowledge the message just before the shell's teardown tick.
    Close,
}

/// The `PSIV_DEBUG_EVENT=0x8007` MeetingRika fixture: the BioPlant B4 entry
/// with a full party, an in-memory retail save and no file behind it.
///
/// `None` for an event this family has no state for; the shell reports that as
/// "no fixture for this event" rather than starting a scene on a wrong map.
#[must_use]
pub fn scene_fixture(
    data: GameData,
    event: u16,
    step_frames: StepFrames,
) -> Option<Result<Session, String>> {
    // The ship's destination menu (`PSIV_DEBUG_EVENT=0x800D`): the Mota
    // Spaceport at the foot of the gangway, `EventFlag_AlysFound` set so the
    // list is the post-Zio one (`ps4.asm:133728-133735`), a Chaz and Alys party.
    let mut flags: Vec<u16> = Vec::new();
    let mut world = 0;
    let (map, char_x, char_y, party) = match event {
        0x0030 => {
            flags = vec![0x63];
            (
                0x0082,
                0x2F0,
                0x380 + 16,
                [
                    Some(CharId(0)),
                    Some(CharId(5)),
                    Some(CharId(3)),
                    Some(CharId(4)),
                    Some(CharId(6)),
                ],
            )
        }
        0x800D => {
            flags = vec![0x08];
            (
                0x00BF,
                30 * 16,
                20 * 16,
                [Some(CharId(0)), Some(CharId(1)), None, None, None],
            )
        }
        // `Event_HuntersGuild` (`PSIV_DEBUG_EVENT=0x66`): the guild at the
        // cell Aiedo's door lands on, with the board's three row lines on
        // show (`psiv_core::job_row`): the first job collected (taken,
        // earned, paid and offered: `$A000`), the second offered and open
        // (`$C000`), the rest not yet offered (`$E000`). The flags are the
        // pack's rows' own (`guild/guild.json`).
        0x0066 => {
            let Some(guild) = data.guild() else {
                return Some(Err("the pack carries no guild board".into()));
            };
            let [first, second, ..] = guild.rows.as_slice() else {
                return Some(Err("the guild board has fewer than two rows".into()));
            };
            let job = |row: &[u8; 8]| psiv_core::GuildJob::from_row(*row, 0);
            let (first, second) = (job(first), job(second));
            flags = [
                first.taken,
                first.earned,
                first.paid,
                first.available,
                second.available,
            ]
            .map(u16::from)
            .to_vec();
            (
                0x0057,
                17 * 16,
                43 * 16,
                [Some(CharId(0)), Some(CharId(1)), None, None, None],
            )
        }
        0x8007 => (
            0x00AC,
            // The oracle's tape-28 fixture: leader at pixel ($1F0,$1A0) —
            // the retail trigger requires leader Y exactly $1A0.
            0x1F0,
            0x1A0,
            [
                Some(CharId(0)),
                Some(CharId(1)),
                Some(CharId(2)),
                Some(CharId(3)),
                None,
            ],
        ),
        // `Event_EnterAngerTower` (`PSIV_DEBUG_EVENT=0x99`): the Anger Tower
        // (`$FC`) at the cell the Rykros doorway lands on (31,49), Elsydeon
        // (`$D9`) held and `EventFlag_AngerTower` (`$E0`) clear, so the map's
        // entry trigger (`RunEvent_EnterAngerTower`, `ps4.asm:116397`) starts
        // the scene on load, as on the cartridge, and the barrier breaks.
        // Chaz alone, as tape 37 (certification recipe TAPE_37) leaves him: a
        // line-2 sprite, the line the scene holds.
        0x0099 => {
            flags = vec![0xD9];
            (
                0x00FC,
                31 * 16,
                49 * 16,
                [Some(CharId(0)), None, None, None, None],
            )
        }
        // `Cutscene_Ending` (`PSIV_DEBUG_EVENT=0x8021`): where tape 28 leaves
        // the cartridge at frame 7200, Chaz alone on map `$13` at pixel
        // (768, 288), so the field sprite the cutscene draws over its panels
        // (`Render_Sprites_In_Cutscenes`) stands where the oracle's does
        // (certification recipe TAPE_38).
        0x8021 => (0x0013, 768, 288, [Some(CharId(0)), None, None, None, None]),
        // `Cutscene_Rykros`: tape 43's explicit fixture shares the ending's
        // post-opening map and leader position; its panels replace the field.
        0x801B => (0x0013, 768, 288, [Some(CharId(0)), None, None, None, None]),
        // `Event_Recovery` (`PSIV_DEBUG_EVENT=0x21`): the same state, which
        // tape 42 (certification recipe TAPE_42) starts the event in; the
        // flashes are palette writes, so any map shows them. The event
        // keeps the field's camera, so the leader stands where tape 28
        // leaves him: object Y 288, whose standing row is one row below.
        0x0021 => (
            0x0013,
            768,
            288 + 16,
            [Some(CharId(0)), None, None, None, None],
        ),
        // `Event_FractOozeFound` (`PSIV_DEBUG_EVENT=0x7D`), a `Retained`
        // window's caller (#644): Monsen (`$73`), whose tree 12 holds its
        // entry `$2F`, with Chaz alone where the overworld's door lands him:
        // object (288, 704), as tape 45 (certification recipe TAPE_45) patches
        // `$F406`/`$F408` before it sets `Event_Index`. The location is the
        // standing row, one row below the object's Y.
        0x007D => (
            0x0073,
            288,
            704 + 16,
            [Some(CharId(0)), None, None, None, None],
        ),
        // `Event_EclipseTorchUsed` (`PSIV_DEBUG_EVENT=0x47`, #593): Dezolis
        // (`$001`, World_Index 1) on foot, Chaz alone at object ($BA0, $F0),
        // as tape 46 (certification recipe TAPE_46) patches `$F406`/`$F408`:
        // just below the trigger's `y<=$E0`, so only the fixture starts it.
        // `EventFlag_Snowstorm` (`$80`) keeps the arrival talk off the load
        // and `EventFlag_Lashiec` (`$9B`) is the trigger's own condition.
        0x0047 => {
            flags = vec![0x80, 0x9B];
            world = 1;
            (
                0x0001,
                0xBA0,
                0xF0 + 16,
                [Some(CharId(0)), None, None, None, None],
            )
        }
        _ => return None,
    };
    // The new palette fixtures and the ending/recovery fixtures use tape
    // 28's retail initializer with the opening completed. Their explicit
    // scene-specific edits above are applied to that base, never blank banks.
    let mut game = if matches!(event, 0x0030 | 0x8021 | 0x801B | 0x0021 | 0x007D | 0x0047) {
        match post_opening_game(&data, step_frames) {
            Ok(game) => game,
            Err(error) => return Some(Err(error)),
        }
    } else {
        GameState::new()
    };
    game.set_party(party);
    for &flag in &flags {
        if let Err(error) = game.set(Flag::event(flag)) {
            return Some(Err(format!("scene fixture flag {flag:#x}: {error}")));
        }
    }
    Some(
        Runtime::from_save(
            data,
            RetailSave {
                snapshot: game.snapshot(),
                location: RetailLocation {
                    world_index: world,
                    map_index_2: 0,
                    map_index: map,
                    char_x,
                    char_y,
                },
            },
            step_frames,
        )
        .map(Session::new)
        .map_err(|error| error.to_string()),
    )
}

/// Tape 07's encounter-entry surface: the Academy Basement with the
/// post-opening banks and Alys/Chaz/Hahn. The selector fires a formation at
/// tick 30; no map-entry scene may run during that fixture lead-in.
pub fn encounter_entry_fixture(data: GameData, step_frames: StepFrames) -> Result<Session, String> {
    let mut game = post_opening_game(&data, step_frames)?;
    game.set_party([
        Some(CharId(1)),
        Some(CharId(0)),
        Some(CharId(2)),
        None,
        None,
    ]);
    let mut runtime = Runtime::from_save(
        data,
        RetailSave {
            snapshot: game.snapshot(),
            location: RetailLocation {
                world_index: 0,
                map_index_2: 0,
                map_index: 0x15,
                char_x: 20 * 16,
                char_y: 10 * 16,
            },
        },
        step_frames,
    )
    .map_err(|error| error.to_string())?;
    runtime.scene_triggers_pending = false;
    Ok(Session::new(runtime))
}

/// The `PSIV_DEBUG_CAMP=1` fixture: tape 22's camp frame, Chaz alone at map
/// `$13`, `Character_X/Y` `($2F0,$140)`, with 500 MST.
///
/// The state is the retail new-game banks plus the two flags the opening earns
/// before control (`EventFlag 7` from Event_GameStart,
/// `EventFlag_PiataChazControl` `$15` from Event_PiataChazAlone) and tape 22's
/// live object positions. Its location is the standing row, `$F408` plus 16
/// ([`RetailLocation`]'s convention): there the player-centred camera is
/// retail's `($258,$E8)` and the leader's sprite lands where the receipt's
/// sprite table puts it, `(152,86)` on screen.
pub fn camp_fixture(data: GameData, step_frames: StepFrames) -> Result<Session, String> {
    camp_fixture_with(data, step_frames, |_| Ok(()))
}

/// Tape 36's state (#128): tape 22's camp with the tape's three fixture
/// patches, a TELEPIPE in the first slot (`$FFFFF410`), every Motavia town
/// visited (`$FFFFF160`) and `EventFlag_PrincipalConfession` (`$0C`), so the
/// TELEPIPE's town list can be drawn against the oracle's.
pub fn camp_travel_fixture(data: GameData, step_frames: StepFrames) -> Result<Session, String> {
    camp_fixture_with(data, step_frames, |game| {
        game.inventory_mut()
            .add(crate::TELEPIPE)
            .map_err(|error| format!("TELEPIPE: {error}"))?;
        for town in 0..16 {
            game.set(Flag::town(town))
                .map_err(|error| format!("town flag {town}: {error}"))?;
        }
        game.set(Flag::event(0x0C))
            .map_err(|error| format!("PrincipalConfession: {error}"))?;
        Ok(())
    })
}

fn camp_fixture_with(
    data: GameData,
    step_frames: StepFrames,
    edit: impl FnOnce(&mut GameState) -> Result<(), String>,
) -> Result<Session, String> {
    let mut game = post_opening_game(&data, step_frames)?;
    game.set_party([Some(CharId(0)), None, None, None, None]);
    game.set_money(500);
    edit(&mut game)?;
    const OBJECTS: [(i32, i32, Direction); 8] = [
        (736, 226, Direction::Down),
        (743, 128, Direction::Left),
        (624, 128, Direction::Left),
        (352, 112, Direction::Down),
        (320, 256, Direction::Right),
        (271, 160, Direction::Left),
        (256, 112, Direction::Down),
        (592, 240, Direction::Down),
    ];
    let mut runtime = Runtime::from_save(
        data,
        RetailSave {
            snapshot: game.snapshot(),
            location: RetailLocation {
                world_index: 0,
                map_index_2: 0xFFFF,
                map_index: 0x13,
                char_x: 0x2F0,
                char_y: 0x140 + 16,
            },
        },
        step_frames,
    )
    .map_err(|error| error.to_string())?;
    for (index, &(x, y, facing)) in OBJECTS.iter().enumerate() {
        runtime
            .set_npc_pixel_position(index, x, y)
            .map_err(|error| format!("camp object {index} position failed: {error}"))?;
        runtime.face_npc(index, facing);
    }
    // Camp opens with the field suspended, so the 30-frame debug lead-in
    // cannot consume another wander step before the receipt-backed state is
    // drawn.
    runtime.set_field_suspended(true);
    Ok(Session::new(runtime))
}

/// The retail new-game banks plus the two flags the opening earns before
/// control: the state tape 22's camp frame is in.
///
/// A blank [`GameState::new`] has `$15` clear, so the map-entry trigger 124
/// replays PiataChazAlone on load and pre-empts the fixture (#44).
fn post_opening_game(data: &GameData, step_frames: StepFrames) -> Result<GameState, String> {
    let mut game = Runtime::new_game(data.clone(), step_frames)
        .map_err(|error| error.to_string())?
        .game()
        .clone();
    mark_opening_complete(&mut game)?;
    Ok(game)
}

/// Apply the opening's two event flags to a first-control test fixture.
pub(crate) fn mark_opening_complete(game: &mut GameState) -> Result<(), String> {
    for id in [7, 21] {
        game.set(Flag::event(id))
            .map_err(|error| format!("post-opening flag {id}: {error}"))?;
    }
    Ok(())
}

/// The debug selectors that drive a session from outside its own frame.
///
/// Each one is what a `PSIV_DEBUG_*` variable does at its tick: the shell
/// reads the variable, and the state it asks for is built here so no shell
/// needs a mutable runtime for it.
impl Session {
    /// Run tape 36's navigation inside the camp-open debug hook. These inputs
    /// advance the simulation, but the shell receives only its next ordinary
    /// frame. That neutral frame begins teardown after acknowledgement.
    pub fn debug_open_telepipe(&mut self, mode: TelepipeMode) -> Result<(), &'static str> {
        use crate::{Button, CampPage, FrameMode, Pad};

        if self
            .camp_view()
            .is_none_or(|view| view.page != CampPage::Root)
        {
            return Err("the TELEPIPE fixture needs the camp root");
        }
        let advance = |session: &mut Self, pad| {
            let frame = session.core_mut().frame(pad);
            if frame.mode != FrameMode::Camp
                || !frame.events.is_empty()
                || !frame.menu_events.is_empty()
            {
                return Err("unexpected event during TELEPIPE navigation");
            }
            Ok(())
        };
        let press = |session: &mut Self, button| {
            advance(session, Pad::new(button))?;
            advance(session, Pad::NEUTRAL)
        };
        for _ in 0..6 {
            if self
                .camp_view()
                .is_some_and(|view| view.page == CampPage::TravelTowns)
            {
                if mode != TelepipeMode::Towns {
                    press(self, Button::Down)?;
                    press(self, Button::Speak)?;
                    if self
                        .camp_view()
                        .is_none_or(|view| view.page != CampPage::TravelReady)
                    {
                        return Err("the teleport message never opened");
                    }
                    if mode == TelepipeMode::Close {
                        advance(self, Pad::new(Button::Speak))?;
                    }
                }
                return Ok(());
            }
            press(self, Button::Speak)?;
        }
        Err("the TELEPIPE town list never opened")
    }

    /// Certification selector: fire the ordinary encounter entry, without
    /// walking until a random encounter. All its timing is the product path.
    pub fn debug_encounter_entry(&mut self, formation: u16) -> crate::RuntimeEvent {
        self.core_mut().runtime.begin_encounter_entry(formation)
    }

    /// Debug-selector family: starts `formation` as an ordinary encounter
    /// battle from outside the field frame, which is what
    /// `PSIV_DEBUG_BATTLE=<formation>` and `PSIV_DEBUG_VEHICLE_BATTLE` do.
    ///
    /// A real battle starts, so the capture that follows plays the same rounds
    /// a player would; nothing about it is a fixture.
    pub fn debug_battle(&mut self, formation: u16) -> BattleFrame {
        let core = self.core_mut();
        match core.start_encounter(formation) {
            Ok(timeline) => {
                if !core.runtime.battle_active() {
                    return BattleFrame::default();
                }
                let mut mode =
                    BattleMode::begin(&core.runtime, timeline, BattleStart::Encounter(formation));
                let frame = mode.start_frame(&core.runtime);
                core.install_battle(mode);
                frame
            }
            Err(error) => BattleFrame {
                view: None,
                started: None,
                fault: Some(format!("debug battle {formation:#05x} refused: {error}")),
                ..BattleFrame::default()
            },
        }
    }

    /// Debug-selector family: the newly-exact probe of `PSIV_DEBUG_BATTLE=0x89`.
    ///
    /// A real `formation` battle starts and its opening timeline is replaced by
    /// `timeline`, so a decoded enemy attack can be watched on the live screen
    /// without a command menu. The battle is real, which means the shared RNG
    /// advances here where the old fixture's did not; no certified capture
    /// covers this selector.
    pub fn debug_battle_probe(&mut self, formation: u16, timeline: BattleTimeline) -> BattleFrame {
        let core = self.core_mut();
        let party = core.runtime.battle_party();
        if party.is_empty() {
            return BattleFrame {
                view: None,
                started: None,
                fault: Some(format!(
                    "debug probe {formation:#05x} refused: the battle party is empty"
                )),
                ..BattleFrame::default()
            };
        }
        match core.runtime.start_battle(formation, party) {
            Ok(_) => {
                if !core.runtime.battle_active() {
                    return BattleFrame::default();
                }
                let mut mode =
                    BattleMode::begin(&core.runtime, timeline, BattleStart::Encounter(formation));
                let frame = mode.start_frame(&core.runtime);
                core.install_battle(mode);
                frame
            }
            Err(error) => BattleFrame {
                view: None,
                started: None,
                fault: Some(format!("debug probe {formation:#05x} refused: {error}")),
                ..BattleFrame::default()
            },
        }
    }

    /// Debug-selector family: starts a transcribed scene from outside the field
    /// frame, which is what `PSIV_DEBUG_EVENT=<event>` does.
    ///
    /// `false` means the pack has no scene for that event, or the runtime
    /// refused to start one (a map-entry trigger already holds the story).
    pub fn debug_start_event(&mut self, event: u16) -> bool {
        self.core_mut().runtime.start_event(event)
    }

    /// Debug-selector family: mounts vehicle `index`, which is what
    /// `PSIV_DEBUG_VEHICLE_INDEX` and `PSIV_DEBUG_VEHICLE` do before the first
    /// frame.
    ///
    /// # Errors
    ///
    /// Whatever [`Runtime::set_vehicle_index`] rejects: an unknown index, or a
    /// mount the current map cannot carry.
    pub fn debug_mount_vehicle(&mut self, index: u16) -> Result<(), crate::BridgeError> {
        self.core_mut().runtime.set_vehicle_index(index)
    }

    /// Debug/replay setup seam: restores one object's cell, facing and wander
    /// state before driving ordinary frames.
    ///
    /// # Errors
    ///
    /// Whatever [`Runtime::restore_object`] rejects.
    pub fn debug_restore_object(
        &mut self,
        npc_index: usize,
        cell: Cell,
        facing: Direction,
        state: WanderState,
    ) -> Result<(), psiv_core::MapError> {
        self.core_mut()
            .runtime
            .restore_object(npc_index, cell, facing, state)
    }

    /// Debug/replay setup seam: seeds the shared field RNG word before driving
    /// ordinary frames.
    pub fn debug_set_rng_seed(&mut self, seed: u32) {
        self.core_mut().runtime.set_rng_seed(seed);
    }
}
