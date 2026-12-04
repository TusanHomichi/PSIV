//! The runtime's dialogue API: what the shell calls, and what the runner
//! needs from the rest of the game.
//!
//! The shell owns no dialogue rule. It hands the runtime one [`Pad`] per
//! frame, draws the [`DialogueView`] it gets back, and presents the
//! [`DialogueSignal`]s — panels, sounds, palettes, log lines. Opening and
//! closing, the typewriter, the choices, the `$F2` writes and the scene
//! acknowledgements all happen in here.
//!
//! The order the two frame calls keep is the cartridge's node order: the
//! window's input came before the field's tick, and the window's own tick came
//! after it. `docs/RUNTIME_DESIGN.md` records why that split is load-bearing
//! (a `$F2` flag write must land after the field tick that precedes it, not
//! before).

use psiv_data::DialogueSet;

use super::selection::DialogueSource;
use crate::Runtime;
use crate::dialogue::{DialogueSignal, DialogueView};
use crate::pad::Pad;

/// What a talk did.
///
/// The two failure kinds are deliberately not one: an object the map never
/// bound says nothing at all (the shell logs the missing binding), while a
/// bound object whose entry shows nothing is ordinary retail data — most of a
/// tree is empty entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NpcDialogueOpen {
    /// A window is up.
    Opened,
    /// The map has no dialogue tree, or the object no dialogue id.
    NoBinding,
    /// The object is bound, but its entry showed nothing: an empty entry, or a
    /// preamble `$F6`.
    Nothing,
}

/// What a scene's dialogue open did.
///
/// Three cases, and the last one is why this is not a `bool`: an entry that
/// resolved to nothing is acknowledged (the scene runs on), while a
/// `SetDialogueTree` address the pack does not have leaves the scene's
/// dialogue barrier *pending*, because every entry index after that op is
/// relative to a tree the runtime cannot read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SceneDialogueOpen {
    /// A window is up.
    Opened,
    /// The entry resolved to nothing: an empty entry, or no pack at all. The
    /// caller acknowledges the scene with `dialogue_closed`.
    Empty,
    /// The scene selected a tree the pack does not have. Nothing opened and
    /// nothing is acknowledged.
    UnknownTree,
}

impl Runtime {
    /// The pack's dialogue, for the renderer's art paths and its own
    /// panel-text tree lookup.
    ///
    /// Every runtime has one: the constructors take it from the data they are
    /// built from, which carries it because [`GameData::load`] read it with the
    /// rest of the pack, and a runtime refuses to build from data without it.
    ///
    /// [`GameData::load`]: psiv_data::GameData::load
    #[must_use]
    pub fn dialogue_pack(&self) -> &DialogueSet {
        self.dialogue
            .pack()
            .expect("a runtime is constructed with its dialogue pack")
    }

    /// Whether a dialogue window is on screen. The shell gates its input on
    /// this and ticks the field with a neutral input while it is true.
    #[must_use]
    pub fn dialogue_open(&self) -> bool {
        self.dialogue.is_open()
    }

    /// What the renderer draws this frame, or `None` with no window up.
    ///
    /// A page the text left on screen is drawn only while a scene runs: a
    /// scene that ends, however it ends, takes the window with it.
    #[must_use]
    pub fn dialogue_view(&self) -> Option<DialogueView> {
        self.dialogue
            .view()
            .filter(|_| self.dialogue.is_open() || self.scene.is_some())
    }

    /// A `$F6` the dialogue fired, once. The shell starts the scene with
    /// [`Runtime::start_event`], on the frame after the flow raised it.
    pub(crate) fn take_dialogue_event(&mut self) -> Option<u16> {
        self.dialogue.take_event()
    }

    /// The `Sound_Index` write the window's input half made this frame.
    pub(crate) fn take_dialogue_sound(&mut self) -> Option<u8> {
        self.dialogue.take_sound()
    }

    /// The dialogue window's input half of a frame: the pad's presses, the
    /// player's answer, and the close.
    ///
    /// Called once per frame, window or not — the pad is latched either way,
    /// so a press reads as fresh exactly once. With a window up this also
    /// mirrors the cartridge's suspension of field-object updates, set at the
    /// same point the shell set it before, which is what keeps the shared RNG
    /// stream identical.
    pub(crate) fn dialogue_frame(&mut self, pad: Pad) -> Vec<DialogueSignal> {
        if self.dialogue.is_open() {
            self.field_suspended = true;
        }
        let notice_up = self.field_notice().is_some();
        self.dialogue.input(&mut self.game, pad, notice_up);
        let signals = self.dialogue.drain_signals();
        self.apply_dialogue_signals(&signals);
        signals
    }

    fn apply_dialogue_signals(&mut self, signals: &[DialogueSignal]) {
        self.dialogue_effects(signals);
        for signal in signals {
            match signal {
                // The scene hears the answer here, before its tick: a scene
                // branch consumes it on this frame, as it did when the shell
                // forwarded the window's pending choice.
                DialogueSignal::ChoiceAnswered(yes) => self.dialogue_choice(*yes),
                // Retail's two closes: `$F7` saves the text cursor for the
                // scene, an entry terminator ends the message.
                DialogueSignal::Closed { suspended } => {
                    // The window routine owns its return, including Get5's
                    // fade before it clears the panel byte and resumes.
                    if *suspended {
                        self.dialogue_closed();
                    } else {
                        self.dialogue_ended();
                    }
                }
                DialogueSignal::Action(_) | DialogueSignal::Log(_) | DialogueSignal::Fault(_) => {}
            }
        }
    }

    /// The dialogue window's own half of a frame: the `$F2` actions released
    /// at their byte positions, the open animation, the typewriter and the
    /// flow's signals.
    ///
    /// The shell calls it after it has run the field and applied the frame's
    /// events — the point the window node's `physics_process` held before the
    /// window moved here. It is a no-op with no window up.
    pub(crate) fn dialogue_tick(&mut self) -> Vec<DialogueSignal> {
        self.dialogue.window(&mut self.game);
        let signals = self.dialogue.drain_signals();
        self.apply_dialogue_signals(&signals);
        signals
    }

    /// A `$F2` `LoadPanel` action is `Panel_Create`: its layers' palettes go
    /// to the palette as a scene panel's do.
    fn dialogue_effects(&mut self, signals: &[DialogueSignal]) {
        if signals
            .iter()
            .any(|signal| matches!(signal, DialogueSignal::Closed { .. }))
        {
            // Retained windows leave their pixels but zero `Panel_Num`.
            self.dialogue.return_panels(self.scene_dialogue_window());
        }
        for signal in signals {
            match signal {
                DialogueSignal::Action(super::DialogueAction::LoadPanel(id)) => {
                    self.effects.cram.panel(*id, self.data.scene_palettes());
                }
                // The Elsydeon breaking: a tone to white and back, on every
                // line, while the text waits (`TextFlow`'s hold).
                DialogueSignal::Action(super::DialogueAction::ElsydeonBroken) => {
                    let (cram, cycle_index) = self.effects.cram_and_cycle_index();
                    cram.tone_and_back(super::ELSYDEON_BROKEN_FRAMES, self.frames, cycle_index);
                }
                _ => {}
            }
        }
    }

    /// Whether the running scene is a high-bit panel cutscene whose panel byte
    /// is up: its dialogue takes the panel layout and the field sprites are
    /// hidden.
    #[must_use]
    pub fn panel_dialogue_mode(&self) -> bool {
        self.scene_panel_sprites
            && self
                .scene_event()
                .is_some_and(|event| event.0 & 0x8000 != 0)
    }

    /// Opens the dialogue an object owns at `npc_index`: the current map's
    /// dialogue tree and the object's dialogue id, then turning the object to
    /// face the party — the cartridge's default for a talk, which `$F3`
    /// suppresses.
    ///
    /// The object's entry id honors map-effect overrides: clinics and story
    /// rooms change what a person says without changing the map-loaded tree.
    pub(crate) fn open_npc_dialogue(&mut self, npc_index: usize) -> NpcDialogueOpen {
        let Some(tree) = self.select_dialogue_tree(DialogueSource::Npc) else {
            return NpcDialogueOpen::NoBinding;
        };
        let Some(dialogue_id) = self.npc_dialogue_id(npc_index) else {
            return NpcDialogueOpen::NoBinding;
        };
        if !self.dialogue.open_entry(tree, dialogue_id, &self.game) {
            return NpcDialogueOpen::Nothing;
        }
        let toward = self.party.leader().facing().opposite();
        self.face_npc(npc_index, toward);
        NpcDialogueOpen::Opened
    }

    /// Type-0 areas select by the live world and unsigned entry byte, before
    /// the normal preamble walk. They never turn an NPC (`ps4.asm:118330-118395`).
    pub(crate) fn open_area_dialogue(&mut self, entry: u8) -> bool {
        let Some(tree) = self.select_dialogue_tree(DialogueSource::Area { entry }) else {
            self.dialogue.fault(format!(
                "world {} interaction selection unavailable; rebuild the runtime pack",
                self.world_index()
            ));
            return false;
        };
        self.dialogue.open_entry(tree, u16::from(entry), &self.game)
    }

    /// Camp `TALK` / `MUMBL` (`Win_TalkDialogue`, `ps4.asm:125774-125980`):
    /// selects `(tree, entry)` from the pack's `TalkOption_DialogueIDs` and
    /// opens it in `DialogueTree31` or `DialogueTree32`.
    pub(crate) fn open_talk_dialogue(&mut self) -> bool {
        let Some((tree, entry)) = self
            .dialogue_pack()
            .trees
            .talk_options
            .as_ref()
            .map(|talk| {
                talk.resolve(self.map.id().0, |flag| {
                    self.game.is_set(psiv_core::Flag::event(flag))
                })
            })
        else {
            self.dialogue
                .fault("camp talk table unavailable; rebuild the runtime pack".to_owned());
            return false;
        };
        self.dialogue.open_entry(tree, entry, &self.game)
    }

    /// Opens a scene-owned line: the entry is resolved against the tree the
    /// scene is reading (its `SetDialogueTree` op, or the map's own binding).
    /// `panel_layout` selects the panel cutscene's portrait placement.
    pub(crate) fn open_scene_dialogue(
        &mut self,
        entry: u16,
        panel_layout: bool,
    ) -> SceneDialogueOpen {
        let Some(tree) = self.scene_dialogue_tree() else {
            return SceneDialogueOpen::UnknownTree;
        };
        self.select_scene_text_loop();
        if self
            .dialogue
            .open_scene_entry(tree, entry, panel_layout, &self.game)
        {
            self.retain_scene_dialogue_page();
            SceneDialogueOpen::Opened
        } else {
            SceneDialogueOpen::Empty
        }
    }

    /// The dialogue tree a running scene's entries index into: the map's own
    /// binding (`MapRecord::dialogue_tree`) until the scene's
    /// `SetDialogueTree` (`$53F00`) points it at another tree, whose number
    /// the pack's tree table supplies from the recorded ROM address.
    ///
    /// `None` when the scene recorded an address no packed tree claims — a
    /// data defect, and one the caller must not paper over: the entry indices
    /// after that op are relative to a tree that is not there.
    #[must_use]
    pub fn scene_dialogue_tree(&self) -> Option<u8> {
        self.select_dialogue_tree(DialogueSource::Scene)
    }

    /// Reopens the scene's saved text cursor (`Saved_Dialogue_Addr`) after its
    /// movement and presentation ops.
    pub(crate) fn resume_scene_dialogue(&mut self, panel_layout: bool) -> bool {
        self.select_scene_text_loop();
        let opened = self.dialogue.resume_scene(panel_layout, &self.game);
        if opened {
            self.retain_scene_dialogue_page();
        }
        opened
    }

    /// Both a fresh entry and a resumed cursor return through the window
    /// kind's own exit. `Event_RunDialogue2` forgets its windows without
    /// destroying them; the ending's inline window is destroyed by its scene.
    fn retain_scene_dialogue_page(&mut self) {
        if self
            .scene_dialogue_window()
            .is_some_and(psiv_core::DialogueWindow::retains_page)
        {
            self.dialogue.hold_page_at_end();
        }
    }

    /// The scene's window routine picks the text loop: `RunText3` for the
    /// ending's windows, `RunText` for the rest.
    fn select_scene_text_loop(&mut self) {
        let text3 = self
            .scene_dialogue_window()
            .is_some_and(psiv_core::DialogueWindow::runs_text3);
        self.dialogue.set_text3(text3);
    }

    /// A line the pack carries outside the trees, opened for the running
    /// scene. False when the pack has none.
    pub(crate) fn open_system_line(&mut self, line: psiv_core::SystemLine) -> bool {
        let entry = match line {
            psiv_core::SystemLine::CannotGetOff => {
                self.dialogue.set_entry(|set| set.cannot_get_off().cloned())
            }
        };
        let Some(entry) = entry else {
            return false;
        };
        self.dialogue.open_system_entry(&entry, &self.game)
    }

    /// The leader's "Nothing here" line for `character_slot` (0 = Chaz): the
    /// cartridge's answer to an empty-handed confirm.
    pub(crate) fn open_nothing_here(&mut self, character_slot: usize) -> bool {
        self.dialogue.open_nothing_here(character_slot, &self.game)
    }

    /// A scene's yes/no branch, with no text choice in front of it.
    pub(crate) fn open_scene_choice(&mut self) -> bool {
        self.dialogue.open_standalone_choice(&self.game)
    }

    /// Displays a static field-status window (a fallen or perished notice)
    /// over the normal frame and font, without the dialogue typewriter.
    pub(crate) fn open_status_dialogue(&mut self, lines: &[String]) -> bool {
        self.dialogue.open_status(lines, &self.game)
    }

    /// While the guild's board is up, a text window closes by itself at its
    /// terminator and its last page stays on screen (`session/job_board.rs`).
    pub(crate) fn dialogue_board_text(&mut self, on: bool) {
        self.dialogue.set_board_text(on);
    }

    /// Closes the window without answering anything or telling the scene: the
    /// debug harness's instant-close path for scene dialogue.
    pub(crate) fn close_dialogue(&mut self) {
        self.dialogue.close_window();
    }
}

#[cfg(test)]
mod tests {
    use crate::dialogue::DialogueRunner;
    use crate::{Runtime, SceneDialogueOpen};
    use psiv_core::{GameState, StepFrames};
    use psiv_data::GameData;
    use std::path::{Path, PathBuf};

    fn pack_dir() -> PathBuf {
        match std::env::var_os("PSIV_RUNTIME_PACK") {
            Some(path) => PathBuf::from(path),
            None => PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .join("runtime-pack"),
        }
    }

    fn runtime() -> Option<Runtime> {
        let dir = pack_dir();
        if !dir.join("dialogue").join("trees.json").is_file() {
            return None;
        }
        let data = GameData::load(Path::new(&dir)).ok()?;
        let rt = Runtime::new(
            data,
            0x010,
            psiv_core::Cell::new(31, 8),
            psiv_core::Direction::Down,
            StepFrames::default(),
        )
        .ok()?;
        Some(rt)
    }

    #[test]
    fn blocking_palette_actions_keep_the_runner_and_cram_clocks_aligned() {
        use crate::dialogue::{DialogueSignal, Opening, TextFlow};
        use crate::pad::{Button, Pad};
        use psiv_data::{ActionKind, Ctrl, DialogueEntry, Segment};

        if !pack_dir().join("manifest.json").is_file() {
            eprintln!("skipping: no runtime pack");
            return;
        }
        let base = runtime().expect("the present runtime pack loads for the palette regression");
        for phase in 0..4 {
            for opening in [false, true] {
                for controls in [false, true] {
                    let mut rt = Runtime::new(
                        base.data.clone(),
                        0x010,
                        psiv_core::Cell::new(31, 8),
                        psiv_core::Direction::Down,
                        StepFrames::default(),
                    )
                    .expect("runtime");
                    let action = Segment::Control(Ctrl::Action {
                        code: 0xF2,
                        operands: vec![12],
                        action: ActionKind::ElsydeonBroken,
                        action_id: 12,
                        sound: None,
                        panel: None,
                        flag: None,
                    });
                    let before = if opening { "" } else { "before" };
                    let mut segments = vec![Segment::Text(before.into()), action.clone(), action];
                    if controls {
                        segments.push(Segment::Control(Ctrl::Wait {
                            code: 0xFD,
                            operands: vec![],
                        }));
                        segments.push(Segment::Text("after".into()));
                    } else {
                        segments.push(Segment::Text("after".into()));
                    }
                    let entry = DialogueEntry {
                        id: 0,
                        text: String::new(),
                        segments,
                        pages: vec![],
                    };
                    let Opening::Window(flow) = TextFlow::open_at(&entry, &rt.game) else {
                        panic!("window");
                    };
                    rt.dialogue.start(Opening::Window(flow), "test");
                    rt.dialogue.revealed = before.len();
                    if !opening {
                        rt.dialogue.open_cells = rt.dialogue.full_cells();
                    }
                    rt.frames = phase;
                    let mut launches = Vec::new();
                    let mut expected = rt.effects.cram.clone();
                    // The tone steps no cycle index; a scratch byte stands in.
                    let mut cycle_index = 0;
                    // Real frame order: input, field palette clock, window dispatch.
                    // Text actions run inside the text routine, after the
                    // nine-frame box opening, never during that animation.
                    let start = if opening { 9 } else { 0 };
                    for frame in 0..=start + 80 {
                        let pad = if frame % 3 == 0 {
                            Pad::NEUTRAL
                        } else {
                            Pad::new(Button::Speak)
                        };
                        rt.dialogue_frame(pad);
                        rt.tick(psiv_core::Input::Neutral);
                        expected.tick(rt.frames, &mut cycle_index);
                        let signals = rt.dialogue_tick();
                        if signals.iter().any(|signal| {
                            matches!(
                                signal,
                                DialogueSignal::Action(
                                    crate::dialogue::DialogueAction::ElsydeonBroken
                                )
                            )
                        }) {
                            launches.push(frame);
                            expected.tone_and_back(20, rt.frames, &mut cycle_index);
                        }
                        assert_eq!(
                            rt.cram().words,
                            expected.view().words,
                            "palette frame {frame}"
                        );
                        let view = rt.dialogue_view().expect("window stays open");
                        if frame < start + 80 {
                            assert_eq!(view.lines, [before], "frame {frame}, opening {opening}");
                            assert_eq!(
                                view.revealed,
                                before.len(),
                                "Speak preserves glyphs on frame {frame}"
                            );
                            assert_eq!(view.page_end, None);
                            assert_eq!(view.choice, None);
                        } else if controls {
                            assert_eq!(view.page_end, Some(psiv_data::PageEnd::Wait));
                        } else {
                            assert_eq!(view.lines, [format!("{before}after")]);
                        }
                    }
                    assert_eq!(launches, [start, start + 40]);
                    // Control: once the blocking loops end, a fresh press
                    // really advances or dismisses the finished page.
                    for _ in 0..40 {
                        rt.dialogue_frame(Pad::NEUTRAL);
                        rt.dialogue_tick();
                    }
                    rt.dialogue_frame(Pad::new(Button::Speak));
                    if controls {
                        assert_eq!(rt.dialogue_view().expect("next page").lines, ["after"]);
                    } else {
                        assert!(!rt.dialogue_open());
                    }
                }
            }
        }
    }

    #[test]
    fn a_portraits_lag_frames_run_no_frame_count_and_no_rng_step() {
        use crate::dialogue::{Opening, TextFlow};
        use crate::pad::Pad;
        use psiv_data::{Ctrl, DialogueEntry, Segment};

        let Some(mut rt) = runtime() else {
            eprintln!("skipping: no runtime pack");
            return;
        };
        let entry = DialogueEntry {
            id: 0,
            text: String::new(),
            segments: vec![
                Segment::Control(Ctrl::Portrait {
                    code: 0xF4,
                    operands: vec![1],
                    id: 1,
                    position: None,
                }),
                Segment::Text("Hey!".into()),
            ],
            pages: vec![],
        };
        let Opening::Window(flow) = TextFlow::open_at(&entry, &rt.game) else {
            panic!("window");
        };
        rt.dialogue.start(Opening::Window(flow), "test");
        // Each frame: (Main_Frame_Count, seed, whether it was a lag frame).
        let mut frames = Vec::new();
        for _ in 0..16 {
            let lag = rt.dialogue.lag_frame();
            rt.dialogue_frame(Pad::NEUTRAL);
            rt.tick(psiv_core::Input::Neutral);
            rt.dialogue_tick();
            frames.push((rt.frames, rt.rng.seed(), lag));
        }
        let lags: Vec<usize> = (0..frames.len()).filter(|&i| frames[i].2).collect();
        // The box opens on frames 0-8; frames 9 and 10 are the portrait's.
        assert_eq!(lags, [9, 10], "{frames:?}");
        for &i in &lags {
            assert_eq!(frames[i].0, frames[i - 1].0, "frame {i} counted");
            assert_eq!(frames[i].1, frames[i - 1].1, "frame {i} stepped the seed");
        }
        // Control: every other frame counts and steps.
        for i in (1..frames.len()).filter(|i| !lags.contains(i)) {
            assert_eq!(frames[i].0, frames[i - 1].0.wrapping_add(1), "frame {i}");
            assert_ne!(frames[i].1, frames[i - 1].1, "frame {i}");
        }
        assert_eq!(rt.dialogue_view().expect("window").portrait, Some(1));
    }

    #[test]
    fn a_scene_tree_address_resolves_through_the_packs_own_table() {
        let Some(mut rt) = runtime() else {
            return;
        };
        // No scene op yet: the map's own binding, exactly as the cartridge
        // starts a scene.
        assert_eq!(
            rt.scene_dialogue_tree(),
            rt.map_record().map(|record| record.dialogue_tree)
        );
        // Alshline's explicit switch away from Zema's map tree: tree 3.
        rt.scene_tree_address = Some(0x1E0_BA0);
        assert_eq!(rt.scene_dialogue_tree(), Some(3));
        // An address no packed tree claims must not fall back to town text.
        rt.scene_tree_address = Some(0x12_3456);
        assert_eq!(rt.scene_dialogue_tree(), None);
    }

    /// The negative control for the acceptance case in
    /// `tests/session_opening.rs`: the pack is the whole difference between a
    /// message box that opens and one that cannot. A runner with no pack — the
    /// state every runtime used to start in, because the title's START and
    /// CONTINUE never called the separate loader — cannot resolve the opening's
    /// first line (academy tree 17, entry `$36`, "Chaz, we have work to do!"),
    /// so the scene waits on a barrier that never clears.
    ///
    /// The loader is gone and the constructors install the pack, so the
    /// control drives the runner's own pack-less default with the same call the
    /// runtime makes for a scene dialogue, then repeats it with the pack in
    /// place.
    #[test]
    fn a_runner_without_the_pack_cannot_open_the_openings_first_line() {
        let mut bare = DialogueRunner::new();
        let game = GameState::new();
        assert!(
            !bare.open_scene_entry(17, 0x36, false, &game),
            "no pack, no window"
        );
        assert!(!bare.is_open());
        assert!(bare.view().is_none());

        let Some(mut rt) = runtime() else {
            return;
        };
        rt.scene_tree_address = Some(0x1EB_A90);
        assert_eq!(rt.scene_dialogue_tree(), Some(17));
        assert_eq!(
            rt.open_scene_dialogue(0x36, false),
            SceneDialogueOpen::Opened
        );
        assert!(rt.dialogue_open(), "the pack opens the same line");
    }

    #[test]
    fn every_scene_dialogue_tree_address_resolves_from_the_pack() {
        let Some(mut rt) = runtime() else {
            return;
        };
        // The pack's own table, read here a second way: a scene's recorded
        // address must land on the tree that table names, not merely on some
        // tree.
        let trees: Vec<(u8, Option<u32>)> = rt
            .dialogue_pack()
            .trees
            .trees
            .iter()
            .map(|tree| (tree.tree, tree.rom_address()))
            .collect();
        for scene in psiv_core::SCENES {
            for op in scene.ops {
                if let psiv_core::SceneOp::SetDialogueTree { rom_addr } = op {
                    let expected = trees
                        .iter()
                        .find(|(_, address)| *address == Some(*rom_addr))
                        .map(|(tree, _)| *tree);
                    assert!(
                        expected.is_some(),
                        "{}: {rom_addr:#x} is no packed tree",
                        scene.name
                    );
                    rt.scene_tree_address = Some(*rom_addr);
                    assert_eq!(
                        rt.scene_dialogue_tree(),
                        expected,
                        "{}: {rom_addr:#x}",
                        scene.name
                    );
                }
            }
        }
    }
}
