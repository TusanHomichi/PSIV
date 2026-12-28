//! The session: the cartridge's main loop, one 60 Hz frame at a time.
//!
//! [`Session`] owns the [`Runtime`] and the frame's own state — the dismiss
//! latch, the previous pad, the save store and the modes — and its whole input
//! surface is one joypad byte per frame: [`Session::frame`]. Everything the
//! field, a scene, the message box, a shop, the camp, the title and a defeat
//! do to a frame is decided here, in the cartridge's order. A frame belongs to
//! one mode:
//!
//! ```text
//! the title            the front door's phases and its rows       (title.rs)
//! the defeat fade      fourteen frames that gate the title's return
//! shop or inn window   the counter's pages own the pad            (shop.rs)
//! camp menu, a chest   the camp's pages own the pad               (camp/)
//! a battle             the menu, the beats, the epilogue          (battle/)
//! the field            1. the field-status windows a defeat queues
//!                      2. the dialogue window's input half
//!                      3. a pending `$F6`
//!                      4. the field, or the scene — starved of input while a
//!                         window is up, or while the story owns the party
//!                      5. the events that open windows: a talk, a counter, a
//!                         scene's line, a choice, "nothing here"
//!                      6. the window's own half
//! ```
//!
//! A window that is up owns the frame before either menu may open, and a chest
//! the field opened pre-empts the camp, as the shell's old dispatcher ordered
//! them. One more thing takes the pad away from a menu: a command the
//! cartridge answers by destroying its window and running an event — the ITEM
//! menu's vehicle actions and Aiedo's inn — which `menu_scene.rs` owns. Those
//! frames belong to the field until the scene ends, when the menu's own resume
//! (nothing for ITEM, the bill and its result line for the inn) runs.
//!
//! The shell that draws the game sends the pad and presents what comes
//! back: it decides nothing about game state, and it has no way to reach one —
//! [`Session::runtime`] hands out a `&Runtime` and the runtime's mutators are
//! crate-private.
//!
//! # The front door
//!
//! Retail powers on into the title (`MainGameProgram`, `ps4.asm:349`;
//! `GameMode_Title`, `ps4.asm:86206`), so a
//! session that starts at the front door is put there by the shell
//! ([`Session::start_title`]), and START, CONTINUE and ERASE DATA complete
//! here: the title's own module owns the rows, the slot rules and the erase
//! confirmation, and the session builds the runtime each choice asks for
//! through [`Session::new_game`] and [`Session::continue_save`]. A defeat ends
//! the same way: [`Runtime::game_over`] hands the session to the fade and the
//! fade hands it back to the title.
//!
//! # The battle
//!
//! A battle is a mode, not a script the shell plays: `EncounterBattleReady` or a
//! scene's `SceneBattleStarted` starts the runtime's own battle inside this
//! frame, and from the next frame on [`Session::frame`] runs the battle loop
//! (`session/battle/`) instead of the field until the presentation closes.
//! [`Frame::battle`] carries that loop's view, its retail sound cues, and the
//! two edges the shell needs: the battle that began, and the battle that is
//! over.
//!
//! # One frame, one call
//!
//! The window's own half runs last because the cartridge's node order has it
//! so: the field node ran before the window node, and an event *opens* the
//! window — an `Interact` that routes to a talk, a scene's
//! [`RuntimeEvent::SceneDialogue`], an empty hand's "nothing here". The box
//! advances its open animation on the frame it opens, so running the window's
//! half before those events were applied would move the box one frame later — a
//! timing change the presentation certification would see. The session applies
//! the opening events itself (`route.rs`) for that reason, and reports
//! what it opened in [`Frame::routed`] for the shell's diagnostics. The
//! field-status windows a defeat queues open at the *top* of the frame for the
//! same reason: the shell's old dispatcher serviced them before everything
//! else, and the box's first input half lands on the frame it opened.
//!
//! # What is not here
//!
//! The press edge — this frame's buttons minus the previous frame's — is the
//! menus', read from `prev_pad`. For the dialogue and the field it is the
//! runtime's, not the session's: [`DialogueRunner`] latches the pad it is
//! handed (`dialogue/mod.rs`, `input`), and the field's confirm button is
//! level-driven with the press spent from `Field_Input_Buffer` when the party
//! comes to rest (`psiv-core/src/field.rs`, `FieldState::tick`). A second latch
//! for those two would be a second answer to a question both already answer.
//!
//! # The boundary
//!
//! `psiv-godot` presents and sends input; it decides nothing about game state.
//! Every path a shell once had into the runtime's mutators goes through this
//! session or is gone: the session's own save store replaces the shell's slot
//! writes, the debug fixtures build their sessions here (`session/debug.rs`),
//! and the runtime's mutators are crate-private. A shell that tries to mutate
//! a frame of game fails to build:
//!
//! ```compile_fail
//! # fn shell(session: &mut psiv_runtime::Session) {
//! session.runtime().tick(psiv_core::Input::Neutral);
//! # }
//! ```
//!
//! The same reference cannot reach any other state-changing method either:
//!
//! ```compile_fail
//! # fn shell(session: &mut psiv_runtime::Session) {
//! session.runtime().close_dialogue();
//! # }
//! ```
//!
//! [`DialogueRunner`]: crate::dialogue::DialogueRunner

mod activity;
mod battle;
mod camp;
pub(crate) mod cursor;
mod debug;
#[cfg(test)]
mod debug_tests;
mod destination;
#[cfg(test)]
mod ending_text3_tests;
mod flight;
mod game_over;
mod job_board;
mod menu_scene;
mod mod_smoke;
mod notices;
mod retail_pace;
mod route;
mod saves;
mod shop;
mod start;
mod state;
#[cfg(test)]
mod tests;
mod title;
mod world_map;

pub use state::{Session, SessionStamp};

pub use activity::Activity;
pub use battle::{
    AttackView, BATTLE_DWELL_FRAMES, BattleBeat, BattleFrame, BattleIdentity, BattleStart,
    BattleView, BeatView, CommandMenuView, CursorMemory, DamageView, EnemyStatus, Fusion,
    FusionPiece, GrowingWindow, MacroEntryView, MacroSlotState, MacroSlotView, MenuPage, MenuRow,
    MenuView, MessageKind, PartyStatus, SkillEntry, SkillSlotView, StripView, TargetKind,
    TechniqueEntry, battle_dwell_frames,
};
#[cfg(test)]
pub(crate) use debug::mark_opening_complete;
pub use debug::{
    TelepipeMode, camp_fixture, camp_travel_fixture, encounter_entry_fixture, scene_fixture,
};
pub use destination::{DestinationPhase, DestinationView};
pub use flight::FlightView;
pub use game_over::{GAME_OVER_FADE_FRAMES, GameOverFrame};
pub use job_board::JobBoardView;
pub use mod_smoke::{ModSmokeReport, run_mod_smoke_test};
pub use notices::FieldNoticeOpened;
pub use retail_pace::{RETAIL_DISMISS_HOLD_FRAMES, RetailPace};
pub use start::{BootSessionConfig, FALLBACK_SPAWN, Start};
pub use title::{
    TitleEntry, TitleErase, TitleFailure, TitleFrame, TitlePhase, TitleView, TitleWindow,
};
pub use world_map::WorldMapView;

use psiv_core::{Cell, Input};
use psiv_data::BattleFiles;

use crate::dialogue::DialogueSignal;
use crate::pad::Pad;
use crate::save::SaveStore;
use crate::{NpcDialogueOpen, Runtime, RuntimeEvent, SceneDialogueOpen};

pub use camp::{
    CampPage, CampView, MACRO_ACTIONS, MacroDraft, OrderDraft, ROOT_OPTIONS, SYSTEM_OPTIONS,
    TOWN_PAGE_ROWS, TeardownView, WindowRecord, WindowRect, WindowTeardown, town_page_rows,
};
pub use shop::{
    SHOP_CONFIRM_ROWS, SHOP_MENU_ROWS, ShopCounterView, ShopOwnedItem, ShopPage, ShopStock,
    ShopView,
};

use battle::BattleMode;
use destination::DestinationMode;
use game_over::GameOverMode;
use job_board::JobBoardMode;
use menu_scene::MenuScene;
use title::TitleMode;
use world_map::WorldMapMode;

/// A `$F6` the dialogue fired, and whether its scene began.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SceneStart {
    /// The event id. A high bit marks a panel cutscene, which the shell runs a
    /// scene transition for (`event & 0x8000`).
    pub event: u16,
    /// Whether a transcribed scene was there to start. `false` leaves the field
    /// in control — the pack has no scene for that event, and the shell logs it.
    pub started: bool,
}

/// Which mode owned a frame.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum FrameMode {
    /// The field, a scene and the message box.
    #[default]
    Field,
    /// The shop or inn window, including the frame that closed it.
    Shop,
    /// The camp menu or a chest window, including the frame that closed it.
    Camp,
    /// The battle loop, including the frame it began and the frame it closed.
    Battle,
    /// The ship's destination menu, including the frame it answered on.
    Destination,
    /// The overworld planet map screen (`FieldRoutine_WorldMap`, #122).
    WorldMap,
    /// The title, including the frame a defeat's fade restored it on.
    Title,
    /// The defeat fade, before the title comes back.
    GameOver,
}

/// Which loop owns the frame.
enum Mode {
    /// The field, its scenes, the message box and the menus over them.
    Field,
    /// The battle loop, with its own menu, beats and epilogue.
    Battle(Box<BattleMode>),
    /// Retail's front door: the phases, the option rows and the slot lists.
    Title(Box<TitleMode>),
    /// The defeat fade that gates the title's return.
    GameOver(Box<GameOverMode>),
}

/// A window the session opened this frame, for the shell's diagnostics and the
/// sprite sequence a talk turns an object to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Routed {
    /// A talk opened `npc_index`'s dialogue (or found none to open).
    Talk {
        /// The object talked to.
        npc_index: usize,
        /// The probe cell that hit it.
        cell: Cell,
        /// What opening the window did.
        outcome: NpcDialogueOpen,
    },
    /// A talk across a counter found no shop row at the object, and fell back
    /// to dialogue (a [`Routed::Talk`] follows).
    CounterWithoutShop {
        /// The probe cell that hit the object.
        cell: Cell,
    },
    /// A counter opened the shop or inn window.
    ShopOpened {
        /// The counter row's id.
        counter: usize,
    },
    /// An empty hand: the leader's "nothing here" line.
    NothingHere,
    /// A scene's line opened.
    SceneDialogue {
        /// The entry.
        entry: u16,
        /// What opening it did.
        outcome: SceneDialogueOpen,
    },
    /// A scene's system line ([`psiv_core::SystemLine`]) opened, or the pack
    /// had none and the scene went on.
    SceneSystemLine {
        /// Which.
        line: psiv_core::SystemLine,
        /// Whether a window opened.
        opened: bool,
    },
    /// The debug harness's auto-close skipped a scene's line without opening
    /// the window.
    SceneDialogueSkipped {
        /// The entry.
        entry: u16,
    },
    /// A scene reopened its saved text cursor.
    SceneDialogueResume {
        /// Whether a window opened (otherwise the scene was released).
        opened: bool,
    },
    /// The debug harness's auto-close skipped a resumed line.
    SceneDialogueResumeSkipped,
    /// A scene's yes/no branch opened with no text in front of it.
    SceneChoice,
    /// A scene's ship destination menu opened.
    DestinationMenu,
}

/// The camp's SAVE failure, on the frame the write failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CampSaveFailure {
    /// The visible slot the SAVE page picked, zero-based.
    pub slot: usize,
    /// Why the write failed.
    pub error: String,
}

/// What one frame produced, in the order the frame produced it.
#[derive(Debug, Default)]
pub struct Frame {
    // Only Session::frame can bind an output to an emission.
    session_stamp: Option<SessionStamp>,
    /// Which mode owned the frame.
    pub mode: FrameMode,
    /// The field's or the scene's events, for the shell to apply: a map to
    /// reload, a scene panel, an encounter to fight. The events the session
    /// routes itself are not here; see [`Frame::routed`].
    pub events: Vec<RuntimeEvent>,
    /// The windows the session opened from the frame's events.
    pub routed: Vec<Routed>,
    /// What the window's input half did — the answer the player gave, the page
    /// they closed, the `$F2` action a scene released.
    pub signals: Vec<DialogueSignal>,
    /// The `$F6` this frame handed to the scene runner, if the dialogue fired
    /// one.
    pub scene_started: Option<SceneStart>,
    /// The input the field was ticked with, for the walk-animation bridge.
    ///
    /// `None` on a frame a window owned: the field was starved with
    /// [`Input::Neutral`], and the shell must not read a step in progress as a
    /// walk of this frame's.
    pub field_input: Option<Input>,
    /// What the window's own half did, after the events were applied.
    pub window_signals: Vec<DialogueSignal>,
    /// The events a camp command produced — a teleport's map change, a new
    /// party order — which the shell applies before the camp's [`Frame::sound`]
    /// and the tick's own events.
    pub menu_events: Vec<RuntimeEvent>,
    /// The sound effect a menu asked for this frame.
    pub sound: Option<u8>,
    /// The field-status window the session opened this frame, which the shell
    /// logs.
    pub notice: Option<FieldNoticeOpened>,
    /// The camp's SAVE when its write failed this frame. The session owns the
    /// store, so the write is no longer a request the shell answers; the
    /// failure carries what the shell's log line said.
    pub camp_save_error: Option<Box<CampSaveFailure>>,
    /// The zero-based slot written by a successful ordinary camp SAVE on this
    /// frame. A pre-existing slot or a failed write never sets this edge.
    pub camp_save_written: Option<usize>,
    /// The battle's own frame while a battle owns the session, including the
    /// frame one began on.
    pub battle: Option<BattleFrame>,
    /// The title's own frame while the title owns the session.
    pub title: Option<TitleFrame>,
    /// The defeat fade's frame, with the title on the frame it restores it.
    pub game_over: Option<GameOverFrame>,
}

impl Frame {
    /// State after this output completed. A synthetic frame has no owner.
    ///
    /// A caller cannot turn a fixture into a missed session output.
    /// ```compile_fail
    /// # fn forge(session: &psiv_runtime::Session) {
    /// let mut frame = psiv_runtime::Frame::default();
    /// frame.session_stamp = Some(session.state_stamp());
    /// # }
    /// ```
    #[must_use]
    pub fn session_stamp(&self) -> Option<SessionStamp> {
        self.session_stamp
    }
}

// Keep the 60 Hz output within its existing budget. Only failed saves need
// space for a diagnostic, so the common case carries just its pointer.
const _: () = assert!(std::mem::size_of::<Frame>() <= 696);

/// Internal session state wrapped by [`Session`]'s tracked stamp owner.
struct SessionCore {
    runtime: Runtime,
    /// The run's save store, when the shell resolved a directory for it. A
    /// session without one refuses every slot operation (`saves.rs`).
    save_store: Option<SaveStore>,
    /// The battle pack, once the shell enabled it: a START or CONTINUE that
    /// builds a fresh runtime enables it on the new one, so a session never
    /// silently loses battles across a front-door choice.
    battle_files: Option<BattleFiles>,
    /// Selectable battle PRNG strategy preserved across front-door rebuilds.
    battle_rng_mode: psiv_core::BattleRngMode,
    /// Opt-in dialogue text reveal speed preserved across front-door rebuilds.
    text_speed: psiv_data::TextSpeed,
    /// Mod-defined scene programs registered on every runtime built or loaded.
    mod_scenes: std::collections::BTreeMap<u16, psiv_data::DataSceneProgram>,
    /// Compiled mod rules (`kit-expr` formulas/rule tables, hooks, providers,
    /// scripts) installed on every runtime built or loaded.
    mod_rules: psiv_data::mods::CompiledRules,
    /// Optional mod `(entry_map, entry_spawn)` override replacing retail START.
    entry_override: Option<(u16, u16)>,
    /// Campaign-mode retail trigger suppression preserved across front-door rebuilds.
    suppress_retail_triggers: bool,
    /// Set while a dialogue is open and until the confirm press is released
    /// after it closes.
    ///
    /// The press that dismissed a window must not immediately re-open the
    /// object: the engine's own press latch resets while the field is starved
    /// with `Neutral`, so the still-held key would read as a fresh press.
    accept_blocked: bool,
    /// Last frame's pad: the menus' presses are the edges against it.
    prev_pad: Pad,
    /// Whether the ending's cleared byte has been written to the store this
    /// session: retail writes it once, the frame the gate passes.
    game_cleared_written: bool,
    shop: Option<ShopView>,
    camp: Option<CampView>,
    /// The destination menu a scene's `SceneOp::DestinationMenu` opened
    /// (`destination.rs`). `Some` means the menu owns the pad.
    destination: Option<DestinationMode>,
    /// The overworld planet map screen (`FieldRoutine_WorldMap`, #122).
    world_map: Option<WorldMapMode>,
    /// The Hunter's Guild list window its scene holds (`job_board.rs`).
    job_board: Option<JobBoardMode>,
    flight: Option<FlightView>,
    /// The scene a menu command handed the field to, and the menu's resume for
    /// when it ends (`menu_scene.rs`). `Some` means the field owns the frames
    /// even with a window's state still held.
    menu_scene: Option<MenuScene>,
    /// The debug harness's switch: scene lines are acknowledged unseen.
    scene_dialogue_autoclose: bool,
    /// The debug harness's switch: the title walks itself to START.
    title_autostart: bool,
    /// The field-status window that has been shown and is waiting to be read.
    notice_open: bool,
    /// Monotonic count of battles installed on this session, distinguishing
    /// rematches of the same formation without global state.
    battle_sequence: u32,
    /// Which loop owns the frame. A battle is entered by the frame that starts
    /// it and left by the frame its presentation closes on; the title is
    /// entered by the shell or by the fade that follows a defeat.
    mode: Mode,
}

/// The field's input for one frame.
///
/// While a scene runs the field gets `Neutral`: the story owns the party. The
/// one exception is retail's final ending gate, which waits for a ButtonStart
/// press (`btst #ButtonStart, (Joypad_Pressed).w`, `ps4.asm:159093-159099`);
/// the session passes that press edge through as the scene's continue input,
/// so a headless tape and a player make the same `Game_Cleared_Flag` write.
fn scene_field_input(
    scene_active: bool,
    awaiting_ending_start: bool,
    pad: Pad,
    pressed: Pad,
) -> Input {
    if !scene_active {
        return pad.field_input();
    }
    if awaiting_ending_start && pressed.held(crate::pad::Button::Start) {
        Input::Action
    } else {
        Input::Neutral
    }
}

impl SessionCore {
    /// A session core over `runtime`, ready for its first frame.
    #[must_use]
    pub(super) fn new(runtime: Runtime) -> SessionCore {
        SessionCore::over(runtime, None)
    }

    pub(super) fn over(runtime: Runtime, save_store: Option<SaveStore>) -> SessionCore {
        let game_cleared_written = runtime.game_cleared();
        SessionCore {
            runtime,
            save_store,
            battle_files: None,
            battle_rng_mode: psiv_core::BattleRngMode::RetailFeel,
            text_speed: psiv_data::TextSpeed::Retail,
            mod_scenes: std::collections::BTreeMap::new(),
            mod_rules: psiv_data::mods::CompiledRules::default(),
            entry_override: None,
            suppress_retail_triggers: false,
            accept_blocked: false,
            prev_pad: Pad::NEUTRAL,
            game_cleared_written,
            shop: None,
            camp: None,
            destination: None,
            world_map: None,
            job_board: None,
            flight: None,
            menu_scene: None,
            scene_dialogue_autoclose: false,
            title_autostart: false,
            notice_open: false,
            battle_sequence: 0,
            mode: Mode::Field,
        }
    }

    /// Advances one frame with this frame's joypad byte.
    pub(super) fn frame(&mut self, pad: Pad) -> Frame {
        let pressed = pad.pressed(self.prev_pad);
        self.prev_pad = pad;
        // The title owns every frame it is up: the shell's own title driver
        // ran in front of the field-status windows and the battle stage too.
        if let Mode::Title(_) = self.mode {
            return self.title_frame(pad);
        }
        // The field-status windows a defeat queues are serviced before
        // everything else, the point the shell's own service ran at: the box
        // that opens here takes its first input half on this same frame.
        let notice = self.serve_field_notice();
        let mut frame = if let Mode::GameOver(_) = self.mode {
            self.game_over_frame()
        } else if let Mode::Battle(_) = self.mode {
            self.battle_frame(pad)
        } else if self.runtime.game_over() {
            // A defeat's boundary. The runtime cleared the scene and the
            // notices when it ended, so nothing else runs until the title is
            // back — not the field, not the shared seed.
            self.mode = Mode::GameOver(Box::new(GameOverMode::new()));
            self.game_over_frame()
        } else if self.runtime.battle_entering() {
            // Entry owns every frame, even if the player presses Camp or
            // Speak. Only the roll frame builds a battle mode.
            let events = self.runtime.tick(Input::Neutral);
            let battle = self.begin_battle(&events);
            Frame {
                mode: self.frame_mode_after_battle_start(),
                events,
                battle,
                ..Frame::default()
            }
        } else if self.runtime.teleporting() {
            self.teleport_frame()
        } else if self.destination.is_some() {
            // A scene handed the frame to the ship's destination menu: it owns
            // the pad until the player answers (`destination.rs`).
            self.destination_frame(pad, pressed)
        } else if self.world_map.is_some() {
            self.world_map_frame(pad, pressed)
        } else if self.job_board_waiting() {
            self.job_board_frame(pressed)
        } else if self.menu_scene.is_some() {
            // A menu handed the field to a scene: the field owns these frames
            // — the cartridge's windows are gone — until the scene ends and
            // the menu's resume runs (`menu_scene.rs`).
            self.field_frame(pad, pressed)
        } else if !self.runtime.dialogue_open() && self.shop.is_some() {
            self.shop_frame(pad, pressed)
        } else if !self.runtime.dialogue_open()
            && let Some(frame) = self.camp_frame(pressed, pad)
        {
            frame
        } else {
            self.field_frame(pad, pressed)
        };
        self.job_board_settle(pressed);
        frame.notice = notice;
        frame
    }

    /// One frame of a teleport's fade-out or load: no menu, no talk, no
    /// pad (`Runtime::tick_teleport`).
    fn teleport_frame(&mut self) -> Frame {
        let events = self.runtime.tick(Input::Neutral);
        let (events, routed) = self.route(events);
        Frame {
            mode: FrameMode::Field,
            events,
            routed,
            ..Frame::default()
        }
    }

    /// One frame of the battle loop.
    fn battle_frame(&mut self, pad: Pad) -> Frame {
        let Mode::Battle(mut mode) = std::mem::replace(&mut self.mode, Mode::Field) else {
            unreachable!("battle_frame runs only in battle mode");
        };
        let battle = mode.frame(&mut self.runtime, pad);
        let close_ready = battle.view.as_ref().is_some_and(|view| view.close_ready);
        if !close_ready {
            self.mode = Mode::Battle(mode);
            return Frame {
                mode: FrameMode::Battle,
                battle: Some(battle),
                ..Frame::default()
            };
        }
        // The battle is over: the field takes the next frame back. A finished
        // battle returns through the map refresh the cartridge runs before
        // revealing the field; a defeat leaves it pending, because the
        // game-over fade owns every frame from here — it begins on this frame,
        // the frame the defeated message's stage closes on, exactly as the
        // shell's own battle driver began it.
        if self.runtime.game_over() {
            self.mode = Mode::GameOver(Box::new(GameOverMode::from_battle(self.battle_sequence)));
            return Frame {
                mode: FrameMode::Battle,
                battle: Some(battle),
                game_over: Some(self.game_over_frame_first()),
                ..Frame::default()
            };
        }
        self.accept_blocked = pad.held(crate::pad::Button::Speak);
        let events = self.runtime.return_to_field();
        let (events, routed) = self.route(events);
        Frame {
            mode: FrameMode::Battle,
            events,
            routed,
            battle: Some(battle),
            ..Frame::default()
        }
    }

    /// The fade's first frame, taken without running the mode: the frame the
    /// battle's defeat ended on carries it beside the battle's own frame.
    fn game_over_frame_first(&mut self) -> GameOverFrame {
        match &mut self.mode {
            Mode::GameOver(mode) => mode.frame(),
            _ => unreachable!("the fade was just installed"),
        }
    }

    /// The field, a scene and the message box.
    fn field_frame(&mut self, pad: Pad, pressed: Pad) -> Frame {
        // The window's input half. The pad reaches the runtime every frame —
        // that latch is what makes a press read as fresh exactly once — and
        // with a window up the accept/choice press and the close are decided
        // here, before the field tick below.
        let window_was_open = self.runtime.dialogue_open();
        let signals = self.runtime.dialogue_frame(pad);
        let window_sound = self.runtime.take_dialogue_sound();
        // A `$F6` the dialogue fired becomes a running scene. The window half
        // of the frame it was fired in already shut the box, so the field sees
        // it on this frame and spends one tick entering the scene.
        let scene_started = self.runtime.take_dialogue_event().map(|event| SceneStart {
            event,
            started: self.runtime.start_event(event),
        });

        let field_input = if window_was_open {
            // An open window owns the input: the runtime already took the
            // press, and the engine gets Neutral (the cartridge swaps
            // Game_Mode_Routine to FieldRoutine_Interaction; we model it by
            // starving the field of input, per the engine's documented
            // non-modal contract).
            self.accept_blocked = true;
            Input::Neutral
        } else {
            let mut input = scene_field_input(
                self.runtime.scene_active(),
                self.runtime.awaiting_ending_start(),
                pad,
                pressed,
            );
            // The press that dismissed a window stays swallowed until released
            // — otherwise the engine (whose press latch reset during the
            // Neutral starvation) reads the still-held key as fresh and
            // reopens the NPC.
            if self.accept_blocked {
                if matches!(input, Input::Action) {
                    input = Input::Neutral;
                } else {
                    self.accept_blocked = false;
                }
            }
            // The guild's windows park the field between its texts, so a Hold's
            // first pass always reaches `job_board_settle`, which tests the pad.
            self.runtime.set_field_suspended(self.job_board.is_some());
            input
        };
        let events = self.runtime.tick(field_input);
        let (events, routed) = self.route(events);
        // Retail writes `Game_Cleared_Flag` the frame the ending's Start gate
        // passes (`ps4.asm:159099`). The session owns the store, so it makes
        // that header write now rather than waiting for the next SAVE.
        if self.runtime.game_cleared() && !self.game_cleared_written {
            // No store, nothing to write. A refused write stays pending and is
            // retried on the next frame rather than silently dropped.
            match self.save_store.as_ref() {
                None => self.game_cleared_written = true,
                Some(store) => match store.mark_game_cleared() {
                    Ok(()) => self.game_cleared_written = true,
                    Err(error) => {
                        eprintln!("save: game cleared, but the SRAM header write failed: {error}")
                    }
                },
            }
        }
        // A menu command's scene may have ended on this frame: the menu's own
        // resume (the Aiedo bill and its result line) runs on the same frame.
        self.resume_menu_scene(&events);
        // An encounter or a scene battle this frame's events asked for starts
        // inside the frame; the battle loop owns the frames after it.
        let battle = self.begin_battle(&events);
        // The window's own half of the same frame, after the events above may
        // have opened it.
        let window_signals = self.runtime.dialogue_tick();
        let sound = route::interaction_sound(&routed).or(window_sound);
        Frame {
            mode: self.frame_mode_after_battle_start(),
            events,
            routed,
            signals,
            scene_started,
            field_input: (!window_was_open).then_some(field_input),
            window_signals,
            sound,
            battle,
            ..Frame::default()
        }
    }

    /// Closes every window and menu mode the field had up. A new runtime, the
    /// title and a defeat's return to it leave none of them behind.
    fn clear_modals(&mut self) {
        self.shop = None;
        self.camp = None;
        self.menu_scene = None;
        self.destination = None;
        self.reset_job_board();
        self.world_map = None;
        self.flight = None;
        self.notice_open = false;
    }

    /// Installs a freshly started battle mode and advances this session's
    /// monotonic battle sequence.
    pub(super) fn install_battle(&mut self, mode: BattleMode) {
        self.battle_sequence = self.battle_sequence.wrapping_add(1);
        self.mode = Mode::Battle(Box::new(mode));
    }

    /// Whether the battle loop owns this session's frames.
    #[must_use]
    pub(super) fn battle_active(&self) -> bool {
        matches!(self.mode, Mode::Battle(_))
    }

    /// The mode of a frame that may have begun a battle: an encounter that
    /// could not start reports its fault on a frame the field still owns.
    fn frame_mode_after_battle_start(&self) -> FrameMode {
        if self.battle_active() {
            FrameMode::Battle
        } else {
            FrameMode::Field
        }
    }
}

impl Session {
    /// A session over `runtime`, ready for its first frame.
    ///
    /// Crate-private: a runtime outside the crate can only be a session that
    /// one of [`Start`]'s constructors built.
    #[must_use]
    pub(crate) fn new(runtime: Runtime) -> Self {
        Self::from_core(SessionCore::new(runtime))
    }

    /// Advances one frame with this frame's joypad byte.
    pub fn frame(&mut self, pad: Pad) -> Frame {
        let mut frame = self.core_mut().frame(pad);
        frame.session_stamp = Some(self.record_emission());
        frame
    }

    /// Opens the camp menu as the debug hook does, with no button. Refused
    /// while a scene runs, as the Camp button is.
    pub fn open_camp_menu(&mut self) -> bool {
        if self.core().runtime.scene_active() {
            return false;
        }
        let view = CampView::open(&self.core().runtime);
        self.core_mut().camp = Some(view);
        true
    }

    /// Opens the shop or inn at counter row `index`, as the debug selector
    /// does, with no talk.
    pub fn open_shop_counter(&mut self, index: usize) -> bool {
        let Some(shops) = self.core().runtime.data().shops() else {
            return false;
        };
        let Some(counter) = shops.counter_index(index) else {
            return false;
        };
        let view = ShopView::open(counter, shops, &self.core().runtime);
        self.core_mut().shop = Some(view);
        true
    }

    /// The shop or inn window, while it is up.
    #[must_use]
    pub fn shop_view(&self) -> Option<&ShopView> {
        self.core().shop.as_ref()
    }

    /// Whether the battle loop owns this session's frames.
    #[must_use]
    pub fn battle_active(&self) -> bool {
        self.core().battle_active()
    }

    /// Identity of the active battle loop on this session, when one owns the
    /// frame. Distinguishes rematches, starts and per-frame progress without
    /// global state.
    #[must_use]
    pub fn battle_identity(&self) -> Option<BattleIdentity> {
        let core = self.core();
        match &core.mode {
            Mode::Battle(mode) => Some(BattleIdentity {
                start: mode.battle_start,
                sequence: core.battle_sequence,
                ticks: mode.battle_ticks,
                started_main_frame_count: mode.started_main_frame_count,
                started_rng_seed: mode.started_rng_seed,
            }),
            _ => None,
        }
    }

    /// Whether `view` matches the live active battle mode's presentation state
    /// on this session. Returns `false` when no battle is active.
    #[must_use]
    pub fn battle_view_matches(&self, view: &BattleView) -> bool {
        let core = self.core();
        match &core.mode {
            Mode::Battle(mode) => mode.matches_view(&core.runtime, view),
            _ => false,
        }
    }

    /// The battle pack enabled on this session, when one was supplied.
    #[must_use]
    pub fn battle_files(&self) -> Option<&BattleFiles> {
        self.core().battle_files.as_ref()
    }

    /// Ends the current battle as escaped and gives the field the next frame.
    ///
    /// The presentation's own failure seam: a shell that cannot build a battle's
    /// art must not leave the fight running unseen, and the shell's error paths
    /// answered exactly this way (`finish_battle_for_outcome(Escaped, 0)`).
    /// Everything else about a battle's end is the battle mode's own decision.
    pub fn abort_battle(&mut self) {
        if !self.battle_active() {
            return;
        }
        let core = self.core_mut();
        let _ = core
            .runtime
            .finish_battle_for_outcome(psiv_core::battle::Outcome::Escaped, 0);
        core.mode = Mode::Field;
    }

    /// The camp menu or chest window, while it is up.
    #[must_use]
    pub fn camp_view(&self) -> Option<&CampView> {
        self.core().camp.as_ref()
    }

    /// The retail frame clock, including presentation-only and modal frames.
    #[must_use]
    pub fn main_frame_count(&self) -> u16 {
        self.core().runtime.main_frame_count()
    }

    /// The runtime, for presentation views.
    ///
    /// This is the read-only half of the session: what to draw, what to play,
    /// where the party is. A frame of game goes through [`Session::frame`], and
    /// the runtime's mutators are crate-private, so a shell cannot reach one
    /// through this reference (see the module's boundary doctests).
    #[must_use]
    pub fn runtime(&self) -> &Runtime {
        &self.core().runtime
    }
}

#[cfg(test)]
mod input_tests {
    use super::*;
    use crate::pad::Button;
    use psiv_core::Direction;

    fn pad(button: Button) -> Pad {
        Pad::NEUTRAL.with(button)
    }

    #[test]
    fn a_scene_gets_neutral_except_the_ending_gates_start_press() {
        let down = pad(Button::Down);
        let start = pad(Button::Start);
        let speak = pad(Button::Speak);
        let start_press = start.pressed(Pad::NEUTRAL);
        let speak_press = speak.pressed(Pad::NEUTRAL);

        // Outside a scene the field's own mapping runs.
        assert_eq!(
            scene_field_input(false, false, down, Pad::NEUTRAL),
            Input::Direction(Direction::Down)
        );
        // A scene owns the party: not even Start or Speak leaks through unless
        // the ending's gate is up.
        assert_eq!(
            scene_field_input(true, false, start, start_press),
            Input::Neutral
        );
        assert_eq!(
            scene_field_input(true, false, speak, speak_press),
            Input::Neutral
        );
        // At the gate, only a Start press edge is the scene's continue input.
        assert_eq!(
            scene_field_input(true, true, start, start_press),
            Input::Action
        );
        assert_eq!(
            scene_field_input(true, true, start, Pad::NEUTRAL),
            Input::Neutral,
            "a held Start is not a new press"
        );
        assert_eq!(
            scene_field_input(true, true, speak, speak_press),
            Input::Neutral,
            "retail waits for ButtonStart, not Speak"
        );
    }
}
