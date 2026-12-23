//! The title: retail's front door, one frame at a time.
//!
//! `TitleRoutinePtrs` (`ps4.asm:86212`) chains the front door's routines —
//! the fading text, the Press Start prompt, the portraits, the scrolling text
//! and finally `TitleRoutine_PickOption` (`ps4.asm:87455`), the option window
//! this mode mirrors. The shell draws the phases; every decision is here:
//! which window is up, what the cursor does, which slot may be continued, and
//! what an accepted row *means*.
//!
//! # Buttons
//!
//! The cartridge's option windows confirm on
//! `ButtonSpeak_Mask|ButtonCamp_Mask|ButtonStart_Mask` and read the press edge
//! out of `Joypad_Pressed` (`TitleRoutine_PickOption`, `ps4.asm:87512-87513`;
//! `Title_NoSavedData`, `ps4.asm:87569-87570`; the CONTINUE slot list at
//! `ps4.asm:87622-87623`; ERASE DATA's list at `ps4.asm:87782-87783`). This
//! port reads the *held* pad and keeps its own latch, which is the same edge
//! for a key that goes down once, and it accepts the same three buttons. The
//! cursor is an Up/Down wrap: `moveq #2, d0` over a three-row window
//! (`ps4.asm:87527-87529`), `moveq #0, d0` over the single START row
//! (`ps4.asm:87572-87574`), `moveq #1, d0` over the two-row ARE YOU SURE?
//! window (`ps4.asm:87918-87920`).
//!
//! # Slot rules
//!
//! `$FFFFED59` is the presence bitmap `loc_4339A` fills by inspecting each of
//! the three slots (`ps4.asm:87474-87477`). CONTINUE's confirm refuses the
//! selected row when its bit is *set* (the slot is empty): it clears
//! `Joypad_Held` and re-enters the list with no state change at all
//! (`loc_43678`, `ps4.asm:87668-87674`), and a slot index that masks to 3 falls
//! back to START instead of loading (`ps4.asm:87710-87716`). ERASE DATA walks
//! the same list (`Title_EraseOption`, `ps4.asm:87746`, and
//! `loc_437F8`, `ps4.asm:87759`; its own empty-row refusal
//! `ps4.asm:87828-87833`), opens the ARE YOU SURE? windows (`ps4.asm:87908`)
//! and erases through `loc_64DC0` (`ps4.asm:87937`) only when the cursor sits
//! on the first row; every other answer backs out to the slot list
//! (`ps4.asm:87925-87927`, `loc_43AF8` at `ps4.asm:87956`).
//!
//! # What this port does differently
//!
//! One fidelity fix, cited and tested: the option rows confirm on
//! `ButtonCamp` as well as `ButtonSpeak` and `ButtonStart`, which the port's
//! earlier held-pad read had dropped. The rest is recorded, not silently
//! corrected, because the certification captures were taken with it:
//!
//! - The Press Start hold is the retail `#$233` (563) frames
//!   (`TitleRoutine_PressStartButton`, `ps4.asm:86926`), and this port opens
//!   the option window when it expires — where the cartridge moves to
//!   `TitleRoutine_CharPortraits` (`Game_Mode_Routine = 8`, `ps4.asm:86943`)
//!   and reaches the option window only through the attract sequence. The
//!   port has no portraits or scrolling-text phase.
//! - Every phase accepts the option window's three buttons; the cartridge's
//!   Press Start hold leaves only on `ButtonStart` (`ps4.asm:86937`).
//! - The Sega and reveal phases advance on a press, which no routine in
//!   `TitleRoutine_FadingText` (`ps4.asm:86220-86387`) reads.
//! - ARE YOU SURE? opens on YES; the cartridge initializes
//!   `Window_Option_Index_3` to 1, the other row (`ps4.asm:87908`).
//! - The port is silent here: the cartridge plays `SFXID_Selection` on the
//!   erase and `SFXID_EnemyKilled` as its payload goes (`ps4.asm:87928`,
//!   `87934`).
//! - Cancel on the option window opens the cartridge's sound test
//!   (`ps4.asm:87517-87526`); this port ignores Cancel.

use psiv_core::{Direction, Input, RETAIL_SLOT_COUNT};

use crate::pad::{Button, Pad};
use crate::save::SaveSlotSummary;

use super::cursor::{SFX_MOVING_CURSOR, SFX_SELECTION, wrap_index};
use super::{Frame, FrameMode, Mode, Session, SessionCore};

/// `TitleRoutine_PressStartButton`'s own countdown: `#$233` frames
/// (`ps4.asm:86926`) in the USA (non-`revision=0`) build.
pub(crate) const PRESS_START_HOLD_TICKS: u32 = 563;

/// Oracle tape 25: the Sega logo holds through frame 200. The retail fade
/// routine runs a frame-counted script and no routine in
/// `TitleRoutine_FadingText` reads the pad, so the hold is presentation timing
/// this port keeps as state: a press during it is swallowed by the phase
/// change, not by the fade.
const SEGA_HOLD_TICKS: u32 = 200;

/// The decoded title mappings settle by roughly frame 450; the transfer is
/// the reveal's own 300-frame script (tape 25).
const TITLE_REVEAL_TICKS: u32 = 299;

/// Retail `Sound_StopMusic` (`$FB`) and `Sound_StopAll` / fade (`$FE`) used by
/// `Title_SoundTest` (`ps4.asm:88421`, `88566`, `88571`, `88649`).
const SOUND_STOP_MUSIC: u8 = 0xFB;
const SOUND_STOP_ALL: u8 = 0xFE;

/// The phases of the front door, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TitlePhase {
    /// The Sega logo's fade and hold.
    Sega,
    /// The background transfer outline, before the title art arrives.
    Reveal,
    /// The settled logo and subtitle with the Press Start prompt.
    PressStart,
    /// The option window: CONTINUE, START, ERASE DATA — or START alone.
    Menu,
    /// CONTINUE's slot list.
    Slots,
    /// ERASE DATA's slot list.
    EraseSlots,
    /// ERASE DATA's ARE YOU SURE? window.
    EraseConfirm,
    /// Post-clear `Title_SoundTest` (`ps4.asm:88420`): unlocked by Cancel on
    /// `Menu` when `Game_Cleared_Flag == 1`.
    SoundTest,
}

/// Which of the title's windows the phase shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TitleWindow {
    /// No window: the art phases.
    None,
    /// The single-row START window of a save-less card.
    NoSave,
    /// CONTINUE, START, ERASE DATA.
    SaveOptions,
    /// The three slot rows, for CONTINUE or ERASE DATA.
    Slots,
    /// ARE YOU SURE? with YES and NO.
    EraseConfirm,
    /// The Sound Test screen (`Title_SoundTest`).
    SoundTest,
}

/// What the shell draws this frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TitleView {
    /// The phase.
    pub phase: TitlePhase,
    /// The window the phase shows.
    pub window: TitleWindow,
    /// The row the cursor is on (or the selected Sound Test track index).
    pub cursor: usize,
    /// The three visible slots: `true` where a valid save sits.
    pub slots: [bool; RETAIL_SLOT_COUNT],
    /// Frames this phase has run: the shell's press-start palette and its
    /// replay samples count from it.
    pub ticks: u32,
    /// Frames since the title appeared, phase changes included.
    pub elapsed: u32,
}

/// What an accepted row asked the session to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TitleAction {
    /// The frame only moved the cursor or a phase.
    None,
    /// START: build the retail initializer's new game.
    Start,
    /// CONTINUE the populated slot.
    Continue(usize),
    /// ERASE DATA the populated slot.
    Erase(usize),
    /// Play the Sound Test track at `index` (`ps4.asm:88547-88562`).
    SoundTestPlay(usize),
    /// Dispatch a raw retail sound command (`$FB` stop music, `$FE` stop/fade).
    SoundCommand(u8),
}

/// The title flow's state.
pub(crate) struct TitleMode {
    phase: TitlePhase,
    ticks: u32,
    elapsed: u32,
    cursor: usize,
    slots: [bool; RETAIL_SLOT_COUNT],
    erasable_slots: [bool; RETAIL_SLOT_COUNT],
    slot_summaries: [Option<SaveSlotSummary>; RETAIL_SLOT_COUNT],
    /// Retail `Game_Cleared_Flag`: unlocks Sound Test via Cancel on `Menu`.
    game_cleared: bool,
    /// Number of tracks in `title/sound_test.json` (48 in US retail).
    sound_test_tracks: usize,
    /// `$FFFFE201`: last base sound id played in Sound Test, for the retail
    /// `DungeonArrange2` -> `DungeonArrange2Cont` repeat override.
    sound_test_last_played: Option<u8>,
    /// The slot ERASE DATA is asking about.
    erase_slot: usize,
    accept_down: bool,
    cancel_down: bool,
    speak_down: bool,
    camp_down: bool,
    start_down: bool,
    direction_down: bool,
    /// The debug harness's switch (`PSIV_DEBUG_TITLE_AUTOSTART`): walk the
    /// phases with synthetic accepts and select START.
    autostart: bool,
    /// The `Sound_Index` write this frame's step or pick made.
    sound: Option<u8>,
}

impl TitleMode {
    /// The title over `slots`, at its first frame.
    pub(crate) fn new(
        slots: [bool; RETAIL_SLOT_COUNT],
        game_cleared: bool,
        sound_test_tracks: usize,
        autostart: bool,
    ) -> TitleMode {
        TitleMode {
            phase: TitlePhase::Sega,
            ticks: 0,
            elapsed: 0,
            cursor: 0,
            slots,
            erasable_slots: slots,
            slot_summaries: [None, None, None],
            game_cleared,
            sound_test_tracks,
            sound_test_last_played: None,
            erase_slot: 0,
            accept_down: false,
            cancel_down: false,
            speak_down: false,
            camp_down: false,
            start_down: false,
            direction_down: false,
            autostart,
            sound: None,
        }
    }

    pub(crate) fn with_slot_summaries(
        mut self,
        slot_summaries: [Option<SaveSlotSummary>; RETAIL_SLOT_COUNT],
    ) -> Self {
        self.slot_summaries = slot_summaries;
        self
    }

    pub(crate) fn with_erasable_slots(mut self, erasable_slots: [bool; RETAIL_SLOT_COUNT]) -> Self {
        self.erasable_slots = erasable_slots;
        self
    }

    fn has_any_slot(&self) -> bool {
        self.slots.iter().any(|slot| *slot) || self.erasable_slots.iter().any(|slot| *slot)
    }

    /// The step's or pick's sound this frame, once.
    pub(crate) fn take_sound(&mut self) -> Option<u8> {
        self.sound.take()
    }

    pub(crate) fn view(&self) -> TitleView {
        TitleView {
            phase: self.phase,
            window: self.window(),
            cursor: self.cursor,
            slots: if self.phase == TitlePhase::EraseSlots {
                self.erasable_slots
            } else {
                self.slots
            },
            ticks: self.ticks,
            elapsed: self.elapsed,
        }
    }

    /// The window the phase shows. `Title_NoSavedData` (`ps4.asm:87545`)
    /// creates the one-row window when no slot holds a save.
    fn window(&self) -> TitleWindow {
        match self.phase {
            TitlePhase::Menu if self.has_any_slot() => TitleWindow::SaveOptions,
            TitlePhase::Menu => TitleWindow::NoSave,
            TitlePhase::Slots | TitlePhase::EraseSlots => TitleWindow::Slots,
            TitlePhase::EraseConfirm => TitleWindow::EraseConfirm,
            TitlePhase::SoundTest => TitleWindow::SoundTest,
            TitlePhase::Sega | TitlePhase::Reveal | TitlePhase::PressStart => TitleWindow::None,
        }
    }

    /// One title frame.
    pub(crate) fn frame(&mut self, pad: Pad) -> TitleAction {
        self.sound = None;
        self.ticks = self.ticks.saturating_add(1);
        self.elapsed = self.elapsed.saturating_add(1);
        // Debug-only fix-loop selector, same family as PSIV_DEBUG_EVENT: walk
        // the title phases with synthetic accepts and select START, so the
        // new-game handoff is testable without an input device. The shell sets
        // the switch; the runtime never reads the environment.
        if self.autostart
            && self.ticks > 10
            && matches!(
                self.phase,
                TitlePhase::Sega | TitlePhase::Reveal | TitlePhase::PressStart | TitlePhase::Menu
            )
        {
            if matches!(self.phase, TitlePhase::Menu) {
                self.cursor = if self.has_any_slot() { 1 } else { 0 };
            }
            return self.accept();
        }
        // Edge latches for individual buttons (needed by Sound Test and the
        // Menu Cancel trigger) as well as the combined accept latch.
        let speak_down = pad.held(Button::Speak);
        let camp_down = pad.held(Button::Camp);
        let start_down = pad.held(Button::Start);
        let cancel_down = pad.held(Button::Cancel);
        let speak_pressed = speak_down && !self.speak_down;
        let camp_pressed = camp_down && !self.camp_down;
        let start_pressed = start_down && !self.start_down;
        let cancel_pressed = cancel_down && !self.cancel_down;
        self.speak_down = speak_down;
        self.camp_down = camp_down;
        self.start_down = start_down;
        self.cancel_down = cancel_down;

        let accept_down = speak_down || camp_down || start_down;
        let pressed = accept_down && !self.accept_down;
        self.accept_down = accept_down;

        if self.phase == TitlePhase::SoundTest {
            let direction = match pad.field_input() {
                Input::Direction(direction) => Some(direction),
                _ => None,
            };
            let direction_pressed = direction.is_some() && !self.direction_down;
            self.direction_down = direction.is_some();
            // `Title_SoundTestLoop` (`ps4.asm:88525-88572`):
            // Start exits; Down/Right next track; Up/Left previous track;
            // Speak plays; Cancel stops music ($FB); Camp stops/fades all ($FE).
            if start_pressed {
                self.phase = TitlePhase::Menu;
                self.cursor = 0;
                self.ticks = 0;
                self.sound_test_last_played = None;
                return TitleAction::SoundCommand(SOUND_STOP_MUSIC);
            }
            if direction_pressed && let Some(direction) = direction {
                self.move_menu(direction);
            }
            if speak_pressed {
                return TitleAction::SoundTestPlay(self.cursor);
            }
            if cancel_pressed {
                return TitleAction::SoundCommand(SOUND_STOP_MUSIC);
            }
            if camp_pressed {
                return TitleAction::SoundCommand(SOUND_STOP_ALL);
            }
            return TitleAction::None;
        }

        // `TitleRoutine_PickOption` (`ps4.asm:87517-87526`): Cancel on the
        // save-present option window opens `Title_SoundTest` when
        // `Game_Cleared_Flag == 1`.
        if self.phase == TitlePhase::Menu
            && cancel_pressed
            && self.game_cleared
            && self.sound_test_tracks > 0
            && self.has_any_slot()
        {
            self.phase = TitlePhase::SoundTest;
            self.cursor = 0;
            self.ticks = 0;
            self.sound_test_last_played = None;
            return TitleAction::SoundCommand(SOUND_STOP_MUSIC);
        }

        // An accept row is not also a cursor move: the cartridge's confirm
        // branch runs before its cursor routine on the same `Joypad_Pressed`.
        let direction = if accept_down {
            None
        } else {
            match pad.field_input() {
                Input::Direction(direction) => Some(direction),
                _ => None,
            }
        };
        let direction_pressed = direction.is_some() && !self.direction_down;
        self.direction_down = direction.is_some();
        if direction_pressed && let Some(direction) = direction {
            self.move_menu(direction);
        }
        let choice = if pressed {
            self.accept()
        } else {
            TitleAction::None
        };
        if choice == TitleAction::None {
            match self.phase {
                TitlePhase::Sega if self.ticks > SEGA_HOLD_TICKS => {
                    self.phase = TitlePhase::Reveal;
                    self.ticks = 0;
                }
                TitlePhase::Reveal if self.ticks > TITLE_REVEAL_TICKS => {
                    self.phase = TitlePhase::PressStart;
                    self.ticks = 0;
                }
                TitlePhase::PressStart if self.ticks >= PRESS_START_HOLD_TICKS => {
                    self.phase = TitlePhase::Menu;
                    self.ticks = 0;
                }
                _ => {}
            }
        }
        choice
    }

    /// Moves the cursor over the phase's rows. The option and ARE YOU SURE?
    /// windows run `Win_UpdateCursorUpDown` (`ps4.asm:87529`, `:87574`,
    /// `:87920`), whose every step writes `$F2`. The slot list's
    /// `FieldObj_SaveSlotCursor` steps on Left/Right, stops at either end and
    /// writes `$F2` only when it moves (`:91880-91912`); this port's slot list
    /// steps on Up/Down and wraps, so its every step moves and sounds, and a
    /// Left/Right press there neither moves nor sounds.
    fn move_menu(&mut self, direction: Direction) {
        let before = self.cursor;
        self.step_menu(direction);
        let stepped = match self.phase {
            TitlePhase::Menu | TitlePhase::EraseConfirm => {
                matches!(direction, Direction::Up | Direction::Down)
            }
            TitlePhase::Slots | TitlePhase::EraseSlots => self.cursor != before,
            _ => false,
        };
        if stepped {
            self.sound = Some(SFX_MOVING_CURSOR);
        }
    }

    fn step_menu(&mut self, direction: Direction) {
        if self.phase == TitlePhase::SoundTest {
            let count = self.sound_test_tracks;
            if count == 0 {
                return;
            }
            let forward = matches!(direction, Direction::Down | Direction::Right);
            self.cursor = wrap_index(self.cursor, count, forward);
            return;
        }
        let count = match self.phase {
            TitlePhase::Menu if self.has_any_slot() => 3,
            TitlePhase::Menu => 1,
            TitlePhase::Slots | TitlePhase::EraseSlots => RETAIL_SLOT_COUNT,
            TitlePhase::EraseConfirm => 2,
            _ => return,
        };
        self.cursor = match direction {
            Direction::Up => wrap_index(self.cursor, count, false),
            Direction::Down => wrap_index(self.cursor, count, true),
            _ => self.cursor,
        };
    }

    /// An accepted row. `TitleRoutine_PickOption` writes `$F3` as Start
    /// leaves the prompt (`ps4.asm:87456`); the option windows on their pick
    /// (`:87534`, `:87579`); the slot lists on a row that holds a save
    /// (`:87676`, `:87836`); and ARE YOU SURE? on YES (`:87928`), not on NO
    /// (`loc_43AF8`).
    fn accept(&mut self) -> TitleAction {
        let picked = match self.phase {
            TitlePhase::PressStart => true,
            TitlePhase::Menu => {
                !(self.has_any_slot() && self.cursor == 0 && !self.slots.iter().any(|slot| *slot))
            }
            TitlePhase::Slots => self.slots.get(self.cursor).copied().unwrap_or(false),
            TitlePhase::EraseSlots => self
                .erasable_slots
                .get(self.cursor)
                .copied()
                .unwrap_or(false),
            TitlePhase::EraseConfirm => self.cursor == 0,
            TitlePhase::Sega | TitlePhase::Reveal | TitlePhase::SoundTest => false,
        };
        if picked {
            self.sound = Some(SFX_SELECTION);
        }
        match self.phase {
            TitlePhase::Sega => {
                self.phase = TitlePhase::Reveal;
                self.ticks = 0;
            }
            TitlePhase::Reveal => {
                self.phase = TitlePhase::PressStart;
                self.ticks = 0;
            }
            TitlePhase::PressStart => {
                self.phase = TitlePhase::Menu;
                self.ticks = 0;
            }
            TitlePhase::Menu if !self.has_any_slot() => {
                return TitleAction::Start;
            }
            TitlePhase::Menu if self.cursor == 0 => {
                if let Some(first) = self.slots.iter().position(|slot| *slot) {
                    self.phase = TitlePhase::Slots;
                    self.cursor = first;
                }
            }
            TitlePhase::Menu if self.cursor == 1 => return TitleAction::Start,
            TitlePhase::Menu => {
                self.phase = TitlePhase::EraseSlots;
                self.cursor = self
                    .erasable_slots
                    .iter()
                    .position(|slot| *slot)
                    .unwrap_or(0);
            }
            // An empty row is refused with no state change: the cartridge
            // clears the held pad and re-enters the list (`ps4.asm:87678`).
            TitlePhase::Slots if self.slots.get(self.cursor).copied().unwrap_or(false) => {
                return TitleAction::Continue(self.cursor);
            }
            TitlePhase::Slots => {}
            TitlePhase::EraseSlots
                if self
                    .erasable_slots
                    .get(self.cursor)
                    .copied()
                    .unwrap_or(false) =>
            {
                self.erase_slot = self.cursor;
                self.phase = TitlePhase::EraseConfirm;
                self.cursor = 0;
            }
            TitlePhase::EraseSlots => {}
            // YES erases; NO (`loc_43AF8`) backs out to the slot list.
            TitlePhase::EraseConfirm if self.cursor == 0 => {
                return TitleAction::Erase(self.erase_slot);
            }
            TitlePhase::EraseConfirm => {
                self.phase = TitlePhase::EraseSlots;
                self.cursor = self.erase_slot;
            }
            TitlePhase::SoundTest => {}
        }
        TitleAction::None
    }

    /// The slot's payload was zeroed: its row leaves the list and the option
    /// window comes back, as `loc_64DC0`'s return through `loc_4335C` does.
    pub(crate) fn finish_erase(&mut self, slot: usize, erased: bool) {
        if erased {
            if let Some(row) = self.slots.get_mut(slot) {
                *row = false;
            }
            if let Some(row) = self.erasable_slots.get_mut(slot) {
                *row = false;
            }
            if let Some(summary) = self.slot_summaries.get_mut(slot) {
                *summary = None;
            }
            self.phase = TitlePhase::Menu;
            self.cursor = 0;
            self.ticks = 0;
        } else {
            self.phase = TitlePhase::EraseSlots;
            self.cursor = slot;
        }
    }
}

/// What a title frame asked the shell to do, after the session did the rest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TitleFrame {
    /// What to draw. `None` on the frame START or CONTINUE handed the session
    /// to the field: the front door is over and its nodes come down.
    pub view: Option<TitleView>,
    /// The game this frame entered, when START or CONTINUE did.
    pub entered: Option<TitleEntry>,
    /// The erase this frame ran, when ERASE DATA did.
    pub erased: Option<TitleErase>,
    /// Why a row could not complete, for the shell's log. The title stays up.
    pub failure: Option<TitleFailure>,
    /// Retail `Sound_Index` byte this frame wrote: a window's cursor step or
    /// pick (`$F2`/`$F3`), or `Title_SoundTest`'s track id, `$FB` stop music
    /// or `$FE` stop/fade all.
    pub sound_request: Option<u8>,
}

/// The game a title frame entered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TitleEntry {
    /// START enters a pack's field directly, through an entry override or
    /// an initializer without an opening event.
    StartedDirectly,
    /// START ran the retail initializer and attempted the opening event.
    Started {
        /// Whether Event_GameStart's scene started.
        event_started: bool,
    },
    /// CONTINUE: the slot loaded and validated.
    Continued {
        /// The visible slot, zero-based.
        slot: usize,
    },
}

/// The erase a title frame ran.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TitleErase {
    /// The slot's physical payload was zeroed; its row left the list.
    Erased {
        /// The visible slot, zero-based.
        slot: usize,
        /// The file that was rewritten.
        path: String,
    },
    /// The erase failed; the title is back on the slot list with the cursor on
    /// that slot.
    Failed {
        /// The visible slot, zero-based.
        slot: usize,
        /// The store's own message.
        error: String,
    },
}

/// A front-door row that could not complete.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TitleFailure {
    /// START could not build the retail initializer's runtime.
    NewGame(String),
    /// CONTINUE could not load or validate the slot.
    Continue {
        /// The visible slot, zero-based.
        slot: usize,
        /// The validator's or the store's message.
        error: String,
    },
}

impl Session {
    /// Puts the session at retail's front door and returns its first view.
    ///
    /// The shell calls this where the cartridge's `MainGameProgram` enters the
    /// title sequence: on a power-on boot, and after the fade a defeat leaves
    /// behind. The title owns every frame from here until START or CONTINUE
    /// enters the game.
    pub fn start_title(&mut self) -> TitleView {
        self.core_mut().enter_title()
    }

    /// Cached read-only save slot summaries for the active title screen
    /// (`[None, None, None]` outside title mode or when no save store is bound).
    #[must_use]
    pub fn title_slot_summaries(&self) -> [Option<SaveSlotSummary>; RETAIL_SLOT_COUNT] {
        match &self.core().mode {
            Mode::Title(mode) => mode.slot_summaries.clone(),
            _ => [None, None, None],
        }
    }

    /// The title's view while it owns the session's frames.
    ///
    /// `None` once START or CONTINUE handed the frame to the field, and on a
    /// defeat's last frame, where [`TitleFrame::view`] carries the view the
    /// shell is about to draw.
    #[must_use]
    pub fn title(&self) -> Option<TitleView> {
        match &self.core().mode {
            Mode::Title(mode) => Some(mode.view()),
            _ => None,
        }
    }

    /// Whether a defeat's fade owns the frames.
    ///
    /// The shell's battle stage keeps its last page on screen through the fade
    /// — only the frame that restores the title takes it down — so it asks
    /// this, not the screen's own visibility, before it drives another battle
    /// frame (`end_battle_presentation` is the other half of the same rule).
    #[must_use]
    pub fn game_over_active(&self) -> bool {
        matches!(self.core().mode, Mode::GameOver(_))
    }
}

impl SessionCore {
    /// Installs the front door over whatever the field had up — a power-on's
    /// and a defeat's one way in. Every window closes, and the press that
    /// brought the title up is blocked until it is released.
    pub(crate) fn enter_title(&mut self) -> TitleView {
        let slot_summaries = self.save_slot_summaries();
        let slots = std::array::from_fn(|i| slot_summaries[i].is_some());
        let erasable_slots = self.erasable_save_slots();
        let game_cleared = self.game_cleared();
        let sound_test_tracks = self
            .runtime
            .data()
            .sound_test()
            .map_or(0, |st| st.tracks.len());
        let autostart = self.title_autostart;
        self.clear_modals();
        self.mode = Mode::Title(Box::new(
            TitleMode::new(slots, game_cleared, sound_test_tracks, autostart)
                .with_slot_summaries(slot_summaries)
                .with_erasable_slots(erasable_slots),
        ));
        self.accept_blocked = true;
        match &self.mode {
            Mode::Title(mode) => mode.view(),
            _ => unreachable!("the title was just installed"),
        }
    }

    /// One frame of the front door.
    ///
    /// START, CONTINUE and ERASE DATA complete here, inside the frame the
    /// player chose them on: the session builds the new game or loads the slot
    /// with no round trip through the shell, and the shell learns what happened
    /// from [`TitleFrame`].
    pub(crate) fn title_frame(&mut self, pad: Pad) -> Frame {
        let (action, step_sound) = match &mut self.mode {
            Mode::Title(mode) => (mode.frame(pad), mode.take_sound()),
            _ => unreachable!("title_frame runs only in title mode"),
        };
        let mut entered = None;
        let mut erased = None;
        let mut failure = None;
        let mut sound_request = step_sound;
        match action {
            TitleAction::None => {}
            TitleAction::SoundCommand(id) => sound_request = Some(id),
            TitleAction::SoundTestPlay(index) => {
                let last_played = match &self.mode {
                    Mode::Title(mode) => mode.sound_test_last_played,
                    _ => None,
                };
                if let Some((play_id, base_id)) = self
                    .runtime
                    .data()
                    .sound_test()
                    .and_then(|st| st.resolve_play(index, last_played))
                {
                    if let Mode::Title(mode) = &mut self.mode {
                        mode.sound_test_last_played = Some(base_id);
                    }
                    sound_request = Some(play_id);
                }
            }
            TitleAction::Erase(slot) => match self.erase_slot(slot) {
                Ok(path) => {
                    if let Mode::Title(mode) = &mut self.mode {
                        mode.finish_erase(slot, true);
                    }
                    erased = Some(TitleErase::Erased {
                        slot,
                        path: path.display().to_string(),
                    });
                }
                Err(error) => {
                    if let Mode::Title(mode) = &mut self.mode {
                        mode.finish_erase(slot, false);
                    }
                    erased = Some(TitleErase::Failed {
                        slot,
                        error: error.to_string(),
                    });
                }
            },
            TitleAction::Start => match self.start_new_game() {
                Ok(entry) => entered = Some(entry),
                Err(error) => failure = Some(TitleFailure::NewGame(error)),
            },
            TitleAction::Continue(slot) => match self.continue_save(slot) {
                Ok(()) => entered = Some(TitleEntry::Continued { slot }),
                Err(error) => failure = Some(TitleFailure::Continue { slot, error }),
            },
        }
        // A completed choice hands the next frame to the field: the title's own
        // view is gone by then, and the shell reads the choice instead. An
        // erase stays on the front door, so its frame still carries the new
        // window the row left behind.
        let view = match &self.mode {
            Mode::Title(mode) => Some(mode.view()),
            _ => None,
        };
        Frame {
            mode: FrameMode::Title,
            title: Some(TitleFrame {
                view,
                entered,
                erased,
                failure,
                sound_request,
            }),
            ..Frame::default()
        }
    }
}

#[cfg(test)]
mod title_tests;
