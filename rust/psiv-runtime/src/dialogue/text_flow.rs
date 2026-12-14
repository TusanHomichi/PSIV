//! The pure retail dialogue text loop.
//!
//! `RunText_CharacterLoop` over the pack's segment streams. Nothing here draws
//! and nothing here owns a frame count: the flow is the byte walker, the
//! runner in this module's parent is its clock.
//!
//! Every `$FA` branch reads the runtime's live [`GameState`] at the moment it
//! is evaluated — a flag written by an embedded `$F2` earlier in the same
//! entry, or by a scene between two chunks, is visible to the next check.
//! Nothing copies the flag bank, so nothing can go stale.

mod stop;

use std::collections::VecDeque;

use psiv_core::{Flag, GameState};
use psiv_data::{
    ActionKind, CHARS_PER_LINE, Ctrl, DialogueEntry, LINES_PER_WINDOW, PORTRAIT_HIDE, PageEnd,
    Segment,
};

/// What opening an entry produced.
pub enum Opening {
    /// A `$FA` preamble was taken: reopen at this entry instead.
    Jump(u16),
    /// A window to show, driven by this flow.
    Window(Box<TextFlow>),
    /// The preamble was `$F6`: the entry fires an event and shows nothing.
    Event(u16),
    /// The entry has nothing to say -- an empty entry, which the cartridge's
    /// dense ids are full of.
    Silent,
}

/// Frames of each of `TextAction_ElsydeonBroken`'s two loops (`moveq #$13, d7`).
pub(crate) const ELSYDEON_BROKEN_FRAMES: u16 = 20;

/// Lag frames `TextCtrlCode_Portrait` spends decompressing the portrait's art
/// (`jsr NemDecomp`, `$06A1D6`): the VInts it straddles find `VInt_Flag`
/// clear. Measured, not derived: every portrait change on tape 43 (ids 1, 4,
/// 6 and 8, `Cutscene_Rykros`) holds `Main_Frame_Count` for two frames between
/// the old portrait's destroy and the new one (frames 7403-7404, 7467-7468,
/// 7723-7724, 7915-7916, 8027-8028, 8507-8508).
pub(crate) const PORTRAIT_LOAD_LAG_FRAMES: u8 = 2;

/// A `$F4` the walk ran: `TextCtrlCode_Portrait` (`$06A18E`), its frames and
/// where on the page it sits.
///
/// The routine writes the portrait's window into `Plane_A_Buffer`, which
/// reaches the screen with the next `DMAPlane_A_VInt`: the one after the
/// next glyph. The window shows the old portrait until the typewriter reaches
/// [`PortraitChange::at`], spends the change's frames, and shows the new one
/// with the glyph after it. Every `$F4` is its own change, in stream order:
/// two on one page, adjacent or apart, each spend their own frames at their
/// own glyph.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PortraitChange {
    /// Glyphs of the page before the `$F4`.
    pub at: usize,
    /// The portrait up before it: the one the previous `$F4` loaded.
    pub previous: Option<u8>,
    /// The talk-mode slot (`$FFFFEC9D`, 0..=2) up before it, if any.
    pub previous_slot: Option<u8>,
    /// The portrait it loads; `None` for `$F4 0`.
    pub portrait: Option<u8>,
    /// The talk-mode slot (`$FFFFEC9D`, 0..=2) it loads, if any.
    pub portrait_slot: Option<u8>,
    /// Counted frames: the `DMAPlane_A_VInt` after destroying a portrait
    /// that was up (`$06A1B4`), which shows the window without one.
    pub destroy_frames: u8,
    /// Lag frames: [`PORTRAIT_LOAD_LAG_FRAMES`] when it loads a portrait.
    pub lag_frames: u8,
}

impl PortraitChange {
    /// Whether it costs frames: `$F4 0` costs none.
    #[must_use]
    pub fn has_frames(&self) -> bool {
        self.destroy_frames > 0 || self.lag_frames > 0
    }
}

/// One retail `$F2` action, released when the typewriter reaches its byte
/// position. Payload-bearing variants keep the decoder's word/byte widths;
/// the runtime applies `SetEventFlag` to [`GameState`] itself, and the
/// remaining variants are dispatched by the presentation layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogueAction {
    /// 0: draw the panel with this id over the text window.
    LoadPanel(u16),
    /// 1: destroy the last panel drawn.
    DestroyLastPanel,
    /// 2: destroy every panel.
    DestroyAllPanels,
    /// 3: queue this sound effect.
    LoadSound(u8),
    /// 4: play this sound effect at once.
    LoadSound2(u8),
    /// 6: reload the palette the window art was loaded with.
    UpdatePalette,
    /// 7: Zio's eyes flash red.
    ZioEyesRed,
    /// 8: pause the music.
    PauseMusic,
    /// 9: resume it.
    ResumeMusic,
    /// 10: the sabotage alarm's red palette.
    SabotageAlarmRedPalette,
    /// 11: set event flag `flag`.
    SetEventFlag(u8),
    /// 12: Elsydeon breaks.
    ElsydeonBroken,
}

/// `SFXID_Brose` (`$CB`).
const SFX_BROSE: u8 = 0xCB;
/// `SFXID_Alarm` (`$DB`).
const SFX_ALARM: u8 = 0xDB;

impl DialogueAction {
    /// The id this action writes to `Sound_Index`; the shell plays it when it
    /// dispatches the action. `TextAction_LoadSound` skips a zero byte
    /// (`beq.s loc_6A5DA`, `ps4.asm:143178`), `TextAction_LoadSound2` writes
    /// its byte as it is (`:143186`), `TextAction_ZioEyesRed` writes
    /// `SFXID_Brose` (`:143206`) and `TextAction_SabotageAlarmRedPal` writes
    /// `SFXID_Alarm` (`:143255`, first of its six writes, one per fade).
    #[must_use]
    pub const fn sound(self) -> Option<u8> {
        match self {
            Self::LoadSound(0) => None,
            Self::LoadSound(id) | Self::LoadSound2(id) => Some(id),
            Self::ZioEyesRed => Some(SFX_BROSE),
            Self::SabotageAlarmRedPalette => Some(SFX_ALARM),
            Self::LoadPanel(_)
            | Self::DestroyLastPanel
            | Self::DestroyAllPanels
            | Self::UpdatePalette
            | Self::PauseMusic
            | Self::ResumeMusic
            | Self::SetEventFlag(_)
            | Self::ElsydeonBroken => None,
        }
    }
}

/// `RunText_CharacterLoop`, one page at a time.
///
/// The rules are the routine's, not a reimplementation of them: the column
/// counter wraps at 32 and breaks the line by itself, the line counter is one
/// bit wide so a full second line waits for input, `$FC` is swallowed when it
/// lands exactly on a wrap, and the interrupt looks at the byte it stopped on
/// before it shows an arrow. `psiv_tools.dialogue_pack.paginate` is the same
/// walk done offline; the tests hold this against it entry by entry.
pub struct TextFlow {
    segments: Vec<Segment>,
    /// Next segment to run.
    index: usize,
    /// Byte offset in the current text run to resume, when a page filled mid-run.
    byte_offset: usize,
    lines: Vec<String>,
    line: usize,
    column: usize,
    portrait: Option<u8>,
    /// Talk-mode portrait slot (`$FFFFEC9D`, 0..=2), `None` outside Talk trees.
    portrait_slot: Option<u8>,
    /// Frames left on a `$F9`.
    hold: u16,
    /// Counted frames inside the current `$F2`, after the box opens.
    action_hold: u16,
    /// Set while a finished page is on screen.
    stop: Option<PageEnd>,
    /// No segments left to run.
    done: bool,
    /// The window is gone.
    closed: bool,
    /// Diagnostic messages for controls that are intentionally not visual
    /// actions, such as a not-taken flag check.
    log: Vec<String>,
    /// A taken mid-message `$FA` jump target; the window rebuilds the flow.
    jump: Option<u16>,
    /// A mid-message `$F6`; the window forwards it to the runtime.
    event: Option<u16>,
    /// The next action at the retail byte position. Pumping stops here so the
    /// window can wait for the preceding glyphs before the shell dispatches it.
    pending_action: Option<DialogueAction>,
    /// This flow's entry id — `$FA` branch targets are relative to it.
    entry_id: u16,
    /// Relative entry counts after `$F5`; zero continues at the current byte.
    choice: Option<[u16; 2]>,
    /// The `$F4`s the walk ran that the window has not finished, in stream
    /// order.
    portrait_changes: VecDeque<PortraitChange>,
    /// The walk stopped at a control behind a pending `$F4`
    /// ([`TextFlow::finish_portrait`] resumes it).
    portrait_hold: bool,
    /// Preamble `$F3` (`KeepNpcFacing`, `ps4.asm:118644-118646`) suppressed
    /// `Interaction_UpdateObj`, keeping the NPC's facing and animation phase.
    keep_npc_facing: bool,
}

impl TextFlow {
    /// Walks the preamble the interaction code eats and starts the message.
    ///
    /// `entry := $FA* ( $F6 event | $F3? text... )`. The `$FA` run is followed
    /// on its not-set branch — event flags do not exist yet — and every skip
    /// is logged.
    #[cfg(test)]
    #[must_use]
    pub fn open(entry: &DialogueEntry) -> Opening {
        TextFlow::open_at(entry, &GameState::new())
    }

    /// [`TextFlow::open`], consulting the live event flags so `$FA` chains
    /// take their set branches (this is how the town reacts to the story, and
    /// how the principal's entry 0 routes to his briefing).
    #[must_use]
    pub fn open_at(entry: &DialogueEntry, game: &GameState) -> Opening {
        let mut log = Vec::new();
        let mut index = 0;
        while let Some(Segment::Control(ctrl @ Ctrl::FlagCheck { .. })) = entry.segments.get(index)
        {
            if let Ctrl::FlagCheck {
                flag, then_entry, ..
            } = ctrl
            {
                if game.is_set(Flag::event(u16::from(*flag))) {
                    // Branch targets are RELATIVE: GetOffsetByID counts
                    // forward from the current entry. (Absolute worked for
                    // the principal only because his chain starts at 0.)
                    return Opening::Jump(entry.id + *then_entry);
                }
                log.push(format!(
                    "flag_check: flag {flag} -> entry {then_entry}, not taken"
                ));
            }
            index += 1;
        }
        if let Some(Segment::Control(Ctrl::Event { id, .. })) = entry.segments.get(index) {
            return Opening::Event(*id);
        }
        let mut keep_npc_facing = false;
        if let Some(Segment::Control(Ctrl::KeepNpcFacing { .. })) = entry.segments.get(index) {
            keep_npc_facing = true;
            log.push("keep_npc_facing: the NPC keeps its facing and animation".to_owned());
            index += 1;
        }

        let mut flow = TextFlow {
            segments: entry.segments[index..].to_vec(),
            index: 0,
            byte_offset: 0,
            lines: vec![String::new()],
            line: 0,
            column: 0,
            portrait: None,
            portrait_slot: None,
            hold: 0,
            action_hold: 0,
            stop: None,
            done: false,
            closed: false,
            log,
            jump: None,
            event: None,
            pending_action: None,
            entry_id: entry.id,
            choice: None,
            portrait_changes: VecDeque::new(),
            portrait_hold: false,
            keep_npc_facing,
        };
        flow.pump(game);
        if flow.done && flow.stop.is_none() {
            return Opening::Silent;
        }
        Opening::Window(Box::new(flow))
    }

    /// Whether preamble `$F3` (`ps4.asm:118644-118646`) suppressed
    /// `Interaction_UpdateObj` for this entry.
    #[must_use]
    pub const fn keep_npc_facing(&self) -> bool {
        self.keep_npc_facing
    }

    /// The one or two lines currently on screen.
    #[must_use]
    pub fn lines(&self) -> &[String] {
        &self.lines
    }

    /// Glyphs on the current page: the typewriter's target count.
    #[must_use]
    pub fn visible_chars(&self) -> usize {
        self.lines.iter().map(|line| line.chars().count()).sum()
    }

    /// The portrait id the walk has reached, if any. The window shows it once
    /// its [`PortraitChange`] has run.
    #[must_use]
    pub fn portrait(&self) -> Option<u8> {
        self.portrait
    }

    /// The talk-mode portrait slot (`$FFFFEC9D`) the walk has reached, if any.
    #[must_use]
    pub fn portrait_slot(&self) -> Option<u8> {
        self.portrait_slot
    }

    /// The first `$F4` the window has not finished, if any.
    #[must_use]
    pub fn pending_portrait(&self) -> Option<&PortraitChange> {
        self.portrait_changes.front()
    }

    /// The window has spent the first pending `$F4`'s frames. Once none is
    /// left, the walk resumes at the control it stopped at.
    pub fn finish_portrait(&mut self, game: &GameState) -> Option<PortraitChange> {
        let change = self.portrait_changes.pop_front();
        if self.portrait_changes.is_empty() && self.portrait_hold {
            self.portrait_hold = false;
            self.pump(game);
        }
        change
    }

    /// Whether a mid-message `$FA` jump or `$F6` event waits for the window
    /// half to service it.
    #[must_use]
    pub fn has_jump_or_event(&self) -> bool {
        self.jump.is_some() || self.event.is_some()
    }

    /// How the page on screen ended, if a page is finished.
    #[must_use]
    pub fn page_end(&self) -> Option<PageEnd> {
        self.stop
    }

    /// Whether the arrow is up: the page is full and more text follows.
    #[must_use]
    pub fn is_waiting(&self) -> bool {
        matches!(
            self.stop,
            Some(PageEnd::Full | PageEnd::Wait | PageEnd::Close)
        )
    }

    /// Whether an accept press would advance or dismiss the page. Unlike
    /// [`TextFlow::is_waiting`] this includes the entry's final `End` page —
    /// the state a scene dialogue rests in until dismissed. `Choice` is
    /// deliberately excluded: advancing one selects an answer.
    #[must_use]
    pub fn is_dismissable(&self) -> bool {
        matches!(
            self.stop,
            Some(PageEnd::Full | PageEnd::Wait | PageEnd::Close | PageEnd::End)
        )
    }

    /// Whether the window is still showing anything.
    #[must_use]
    pub fn is_open(&self) -> bool {
        !self.closed
    }

    /// Whether a delay or blocking action is running.
    #[cfg(test)]
    #[must_use]
    pub fn is_holding(&self) -> bool {
        self.hold > 0 || self.action_hold > 0
    }

    /// Whether an action still owns the text loop.
    pub(crate) fn action_holding(&self) -> bool {
        self.action_hold > 0
    }

    /// Tick an already launched blocking action before dispatching new actions.
    pub(crate) fn tick_action(&mut self, game: &GameState) {
        if self.action_hold > 0 {
            self.action_hold -= 1;
            if self.action_hold == 0 {
                self.pump(game);
            }
        }
    }

    /// One engine tick: runs down a `$F9` delay. Returns whether anything
    /// changed.
    pub fn tick(&mut self, game: &GameState) -> bool {
        if self.hold == 0 {
            return false;
        }
        self.hold -= 1;
        if self.hold > 0 {
            return false;
        }
        self.pump(game);
        true
    }

    /// The accept press. Clears a finished page and runs on, or closes the
    /// window when the message is over.
    pub fn advance(&mut self, game: &GameState) {
        match self.stop {
            None => {}
            Some(PageEnd::Choice) => {}
            Some(PageEnd::End) => {
                self.stop = None;
                self.closed = true;
            }
            Some(_) => {
                self.stop = None;
                self.lines = vec![String::new()];
                self.line = 0;
                self.column = 0;
                if self.done {
                    self.closed = true;
                } else {
                    self.pump(game);
                }
            }
        }
    }

    pub fn has_choice(&self) -> bool {
        self.choice.is_some()
    }

    /// Retail counts `$FF` delimiters from the byte AFTER both operands.
    /// Zero stays inside this entry; positive values skip to later entries.
    pub fn answer_choice(&mut self, yes: bool, game: &GameState) -> bool {
        let Some(offsets) = self.choice.take() else {
            return false;
        };
        let offset = offsets[usize::from(!yes)];
        self.lines = vec![String::new()];
        self.line = 0;
        self.column = 0;
        self.stop = None;
        if offset == 0 {
            self.pump(game);
        } else {
            self.jump = Some(self.entry_id + offset);
        }
        true
    }

    /// Continue a taken in-stream branch without reopening the window or
    /// losing the portrait. Unlike interaction preambles, this executes the
    /// destination through the retail character loop.
    pub fn continue_at(&mut self, entry: &DialogueEntry, game: &GameState) {
        self.entry_id = entry.id;
        self.segments.clone_from(&entry.segments);
        self.index = 0;
        self.byte_offset = 0;
        self.stop = None;
        self.done = false;
        self.closed = false;
        self.portrait_hold = false;
        self.pump(game);
    }

    /// `$F7` and the entry terminator return from `Event_RunDialogue`.
    /// Preserve the byte cursor while the scene moves its actors. Ordinary
    /// page waits continue inside the same call and must not release it.
    pub fn pause_for_scene(&mut self) -> bool {
        if !matches!(self.stop, Some(PageEnd::Close | PageEnd::End)) {
            return false;
        }
        self.closed = true;
        true
    }

    /// The scene's next `RunDialogueResume` reopens at `Saved_Dialogue_Addr`.
    /// At `$F7` this is inside the same entry; at `$FF` it is the next entry.
    pub fn resume_scene(mut self, game: &GameState) -> Opening {
        if self.index >= self.segments.len() {
            return Opening::Jump(self.entry_id + 1);
        }
        self.lines = vec![String::new()];
        self.line = 0;
        self.column = 0;
        // The window's destroy took the portrait with it.
        self.portrait = None;
        self.portrait_slot = None;
        self.portrait_changes.clear();
        self.portrait_hold = false;
        self.stop = None;
        self.closed = false;
        self.done = false;
        self.pump(game);
        Opening::Window(Box::new(self))
    }

    /// Overwrites the operand of the `$F4` the saved cursor resumes on, as
    /// `Event_WreckageEngine` writes `$1(a0)` after `popdlg`. Returns whether
    /// the next segment was a portrait to patch.
    pub fn patch_resume_portrait(&mut self, portrait: u8) -> bool {
        match self.segments.get_mut(self.index) {
            Some(Segment::Control(Ctrl::Portrait { id, operands, .. })) => {
                *id = portrait;
                if let Some(first) = operands.first_mut() {
                    *first = portrait;
                }
                true
            }
            _ => false,
        }
    }

    /// A taken mid-message jump, once.
    pub fn take_jump(&mut self) -> Option<u16> {
        self.jump.take()
    }

    /// A mid-message `$F6` event, once.
    pub fn take_event(&mut self) -> Option<u16> {
        self.event.take()
    }

    /// Whether the next `$F2` has reached the end of the currently revealed
    /// text. An action before the first glyph is ready immediately.
    #[must_use]
    pub fn action_ready(&self, revealed: usize) -> bool {
        self.pending_action.is_some() && revealed >= self.visible_chars()
    }

    /// Takes the action without advancing the byte stream. The caller must
    /// dispatch it, then call [`TextFlow::resume_after_action`].
    pub fn take_pending_action(&mut self) -> Option<DialogueAction> {
        self.pending_action.take()
    }

    /// Resumes the retail text loop once the runner has spent the action's
    /// counted frames. Lag frames belong to the runner and never tick this hold.
    pub fn resume_after_action(&mut self, frames: u16, game: &GameState) {
        self.action_hold = frames;
        if frames == 0 {
            self.pump(game);
        }
    }

    /// Everything the flow could not act on since the last call.
    pub fn drain_log(&mut self) -> Vec<String> {
        std::mem::take(&mut self.log)
    }

    /// The code byte `offset` segments ahead, or `None` when that is text or
    /// past the end -- which is the same lookahead the routine does, since the
    /// entry's own `$FF` terminator is not in the list.
    fn peek(&self, offset: usize) -> Option<u8> {
        match self.segments.get(self.index + offset) {
            Some(Segment::Control(ctrl)) => Some(ctrl.code()),
            _ => None,
        }
    }

    /// `TextCtrlCode_Portrait`: `$F4 0` destroys the portrait with no frame
    /// (`loc_6A29C`); any other id destroys the one up, if any, with a
    /// `DMAPlane_A_VInt` (`$06A1B4`), then decompresses the new art.
    fn change_portrait(&mut self, id: u8, slot: Option<u8>) {
        let previous = self.portrait;
        let previous_slot = self.portrait_slot;
        let up = previous.is_some();
        let load = id != PORTRAIT_HIDE;
        self.portrait = load.then_some(id);
        self.portrait_slot = load.then_some(slot).flatten();
        let destroy = u8::from(load && up);
        let lag = if load { PORTRAIT_LOAD_LAG_FRAMES } else { 0 };
        self.portrait_changes.push_back(PortraitChange {
            at: self.visible_chars(),
            previous,
            previous_slot,
            portrait: self.portrait,
            portrait_slot: self.portrait_slot,
            destroy_frames: destroy,
            lag_frames: lag,
        });
    }

    fn close(&mut self, end: PageEnd) {
        self.stop = Some(end);
    }

    /// `TextCtrlCode_Interrupt`. Returns whether the message ended here.
    ///
    /// It looks at the byte it stopped on before showing anything: the end of
    /// the entry and `$F7` terminate without an arrow, and a following `$FD`
    /// is swallowed so one page does not wait twice.
    fn interrupt(&mut self, waited: PageEnd) -> bool {
        if self.index >= self.segments.len() {
            self.close(PageEnd::End);
            self.done = true;
            return true;
        }
        match self.peek(0) {
            Some(0xF7) => {
                self.index += 1;
                self.close(PageEnd::Close);
            }
            Some(0xFD) => {
                self.index += 1;
                self.close(waited);
            }
            _ => self.close(waited),
        }
        false
    }

    /// Runs segments until a page is finished, a delay starts, or the entry
    /// ends.
    ///
    /// `RunText` runs one byte at a time, so a control with an effect of its
    /// own (`$F2`, `$F6`, `$FA`, a mid-message `$F3`) waits behind a `$F4`
    /// whose frames the window has not spent: the walk stops before it and
    /// [`TextFlow::finish_portrait`] resumes it. Glyphs and page ends still
    /// run on; the window holds the typewriter and the page instead.
    fn pump(&mut self, game: &GameState) {
        while self.index < self.segments.len() {
            let segment_index = self.index;
            if !self.portrait_changes.is_empty()
                && matches!(
                    self.segments[segment_index],
                    Segment::Control(
                        Ctrl::Action { .. }
                            | Ctrl::Event { .. }
                            | Ctrl::FlagCheck { .. }
                            | Ctrl::KeepNpcFacing { .. }
                    )
                )
            {
                self.portrait_hold = true;
                return;
            }
            self.index += 1;
            let stop = match self.segments[segment_index] {
                Segment::Text(_) => self.run_text(segment_index, game),
                Segment::Control(_) => self.run_control(segment_index, game),
            };
            if stop {
                return;
            }
        }
        if self.lines.iter().any(|line| !line.is_empty()) {
            self.close(PageEnd::End);
        }
        self.done = true;
    }

    /// Writes a text run into the window, breaking and paging as it goes.
    /// Returns whether pumping stops here.
    fn run_text(&mut self, segment_index: usize, game: &GameState) -> bool {
        let start = std::mem::take(&mut self.byte_offset);
        let run = match &self.segments[segment_index] {
            Segment::Text(run) => run.as_str(),
            Segment::Control(_) => unreachable!(),
        };
        let run_len = run.len();
        for (rel_byte, ch) in run[start..].char_indices() {
            self.lines[self.line].push(ch);
            self.column += 1;
            if self.column < CHARS_PER_LINE {
                continue;
            }
            self.column = 0;
            // The routine peeks at the next *byte*, which is the next segment
            // only when the run ends on this character.
            let next_byte = start + rel_byte + ch.len_utf8();
            let at_run_end = next_byte == run_len;
            if at_run_end && self.peek(0) == Some(0xF5) {
                let ctrl_index = self.index;
                self.index += 1;
                return self.run_control(ctrl_index, game);
            }
            self.line += 1;
            if at_run_end && self.peek(0) == Some(0xFC) {
                self.index += 1;
            }
            if !self.line.is_multiple_of(LINES_PER_WINDOW) {
                self.lines.push(String::new());
            } else if at_run_end {
                self.interrupt(PageEnd::Full);
                return true;
            } else {
                // More glyphs of this run follow, so the interrupt has nothing
                // to swallow: the page just fills. Resume mid-run.
                self.close(PageEnd::Full);
                self.index -= 1;
                self.byte_offset = next_byte;
                return true;
            }
        }
        false
    }

    /// Runs one control code. Returns whether pumping stops here.
    fn run_control(&mut self, segment_index: usize, game: &GameState) -> bool {
        let Segment::Control(ctrl) = &self.segments[segment_index] else {
            unreachable!()
        };
        match ctrl {
            Ctrl::Newline { .. } => {
                self.column = 0;
                self.line += 1;
                while self.lines.len() <= self.line {
                    // $FC does not check the two-line limit. Retail data never
                    // does this; a pack that did would be a data bug, and the
                    // window would show it rather than hide it.
                    self.lines.push(String::new());
                }
                false
            }
            Ctrl::Wait { .. } => {
                self.interrupt(PageEnd::Wait);
                true
            }
            Ctrl::Close { .. } => {
                self.close(PageEnd::Close);
                true
            }
            &Ctrl::YesNo {
                yes_entry,
                no_entry,
                ..
            } => {
                self.choice = Some([yes_entry, no_entry]);
                self.close(PageEnd::Choice);
                true
            }
            &Ctrl::Portrait { id, position, .. } => {
                self.change_portrait(id, position);
                false
            }
            &Ctrl::Delay { frames, .. } => {
                self.hold = frames;
                true
            }
            &Ctrl::Action {
                action: kind,
                sound,
                panel,
                flag,
                ..
            } => {
                let action = match kind {
                    ActionKind::LoadPanel => panel.map(DialogueAction::LoadPanel),
                    ActionKind::DestroyLastPanel => Some(DialogueAction::DestroyLastPanel),
                    ActionKind::DestroyAllPanels => Some(DialogueAction::DestroyAllPanels),
                    ActionKind::LoadSound => Some(DialogueAction::LoadSound(sound.unwrap_or(0))),
                    ActionKind::LoadSound2 => Some(DialogueAction::LoadSound2(sound.unwrap_or(0))),
                    ActionKind::UpdatePalette => Some(DialogueAction::UpdatePalette),
                    ActionKind::ZioEyesRed => Some(DialogueAction::ZioEyesRed),
                    ActionKind::PauseMusic => Some(DialogueAction::PauseMusic),
                    ActionKind::ResumeMusic => Some(DialogueAction::ResumeMusic),
                    ActionKind::SabotageAlarmRedPalette => {
                        Some(DialogueAction::SabotageAlarmRedPalette)
                    }
                    ActionKind::SetEventFlag => flag.map(DialogueAction::SetEventFlag),
                    ActionKind::ElsydeonBroken => Some(DialogueAction::ElsydeonBroken),
                };
                if let Some(action) = action {
                    self.pending_action = Some(action);
                    true
                } else {
                    self.log.push(format!(
                        "action {kind:?} has an invalid or missing retail payload"
                    ));
                    false
                }
            }
            &Ctrl::FlagCheck {
                flag, then_entry, ..
            } => {
                // The live read: whatever the event flag bank holds at this
                // instant decides the branch, whenever the pump reaches it.
                if game.is_set(Flag::event(u16::from(flag))) {
                    self.jump = Some(self.entry_id + then_entry);
                    self.done = true;
                    self.close(PageEnd::End);
                    return true;
                }
                self.log.push(format!(
                    "flag_check: flag {flag} -> entry {then_entry}, not taken"
                ));
                false
            }
            &Ctrl::Event { id, .. } => {
                self.event = Some(id);
                self.done = true;
                self.close(PageEnd::End);
                true
            }
            Ctrl::KeepNpcFacing { .. } => {
                // Mid-message this reaches TextCtrlCode_Null, which is an rts:
                // the message ends here.
                self.log
                    .push("keep_npc_facing mid-message: ends the message (rts)".to_owned());
                self.close(PageEnd::End);
                self.done = true;
                true
            }
        }
    }
}
