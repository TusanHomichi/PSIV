//! Godot-facing adapter over `psiv_runtime::tape` and
//! `psiv_frame::harness` tape observation/sequencing (#885, #886).
//!
//! The GDScript native tape driver (`tools/native/native_tape.gd`) keeps
//! ordinary Godot input injection (`Input.action_press`/`action_release`),
//! Godot-only RSS/observation/checkpoint I/O, and CLI env/report plumbing; all
//! tape parsing, FNV verification, title driving, boundary-clock acceptance,
//! stop/freeze checks, and save-ack policy live in Rust.

use godot::classes::{IRefCounted, RefCounted};
use godot::prelude::*;
use psiv_frame::harness::{
    TapeAction, TapeConfigError, TapeNext, TapeObservation, TapeReplayConfig, TapeSequencer,
    TapeSessionState, TapeSummary, TitleDriver, TitleGoal,
};
use psiv_runtime::tape::{Tape, TapeStart, fnv1a64};

use crate::Field;

const BOUNDARY_UNAVAILABLE_ERROR: &str = "native tape boundary probe is unavailable";

const STEP_FAIL: i64 = -1;
const STEP_WAIT: i64 = 0;
const STEP_TITLE_PAD: i64 = 1;
const STEP_HANDOFF: i64 = 2;
const STEP_CONSUMED: i64 = 3;
const STEP_FINISH: i64 = 4;

const NEXT_APPLY_PAD: i64 = 0;
const NEXT_FREEZE: i64 = 1;

const PROBE_TITLE_FAIL: i64 = -3;
const PROBE_TITLE_NOT_READY: i64 = -2;
const PROBE_TITLE_GAMEPLAY: i64 = -1;

const STEP_CODE_TABLE: [(&str, i64); 11] = [
    ("STEP_FAIL", STEP_FAIL),
    ("STEP_WAIT", STEP_WAIT),
    ("STEP_TITLE_PAD", STEP_TITLE_PAD),
    ("STEP_HANDOFF", STEP_HANDOFF),
    ("STEP_CONSUMED", STEP_CONSUMED),
    ("STEP_FINISH", STEP_FINISH),
    ("NEXT_APPLY_PAD", NEXT_APPLY_PAD),
    ("NEXT_FREEZE", NEXT_FREEZE),
    ("PROBE_TITLE_FAIL", PROBE_TITLE_FAIL),
    ("PROBE_TITLE_NOT_READY", PROBE_TITLE_NOT_READY),
    ("PROBE_TITLE_GAMEPLAY", PROBE_TITLE_GAMEPLAY),
];

fn observe_field(field: &Gd<Field>) -> Result<TapeObservation, String> {
    if !field.is_instance_valid() {
        return Err(BOUNDARY_UNAVAILABLE_ERROR.into());
    }
    field
        .bind()
        .tape_observation_probe()
        .ok_or_else(|| BOUNDARY_UNAVAILABLE_ERROR.into())
}

fn parse_replay_config(
    stop_at: &str,
    drop_pad_at: &str,
    require_save_slot: &str,
) -> Result<TapeReplayConfig, String> {
    let stop_at =
        if stop_at.is_empty() {
            None
        } else {
            Some(stop_at.parse::<u64>().map_err(|_| {
                "PSIV_TAPE_STOP_AT must be a frame count within the tape".to_owned()
            })?)
        };
    let drop_pad_at = if drop_pad_at.is_empty() {
        None
    } else {
        Some(
            drop_pad_at
                .parse::<u64>()
                .map_err(|_| "PSIV_TAPE_DROP_AT must be a non-negative frame index".to_owned())?,
        )
    };
    let require_save_slot = if require_save_slot.is_empty() {
        None
    } else {
        Some(require_save_slot.parse::<usize>().map_err(|_| {
            "PSIV_TAPE_REQUIRE_SAVE_SLOT must be a zero-based slot index".to_owned()
        })?)
    };
    Ok(TapeReplayConfig {
        stop_at,
        drop_pad_at,
        require_save_slot,
        ..TapeReplayConfig::default()
    })
}

fn encode_step_action(action: TapeAction) -> [i64; 4] {
    match action {
        TapeAction::Wait => [STEP_WAIT, 0, 0, 0],
        TapeAction::ApplyTitlePad(pad) => [STEP_TITLE_PAD, i64::from(pad.bits()), 0, 0],
        TapeAction::Handoff { next, .. } => {
            let (next_kind, next_pad) = encode_next(next);
            [STEP_HANDOFF, next_kind, next_pad, 0]
        }
        TapeAction::FrameConsumed { consumed, next, .. } => {
            let (next_kind, next_pad) = encode_next(next);
            [
                STEP_CONSUMED,
                i64::try_from(consumed).unwrap_or(i64::MAX),
                next_kind,
                next_pad,
            ]
        }
        TapeAction::Finish => [STEP_FINISH, 0, 0, 0],
    }
}

fn encode_next(next: TapeNext) -> (i64, i64) {
    match next {
        TapeNext::ApplyPad { pad, .. } => (NEXT_APPLY_PAD, i64::from(pad.bits())),
        TapeNext::Freeze => (NEXT_FREEZE, 0),
    }
}

fn populate_report_dict(dict: &mut VarDictionary, summary: TapeSummary, include_consumed: bool) {
    let set_u64 = |dict: &mut VarDictionary, key: &str, value: u64| {
        let int_val = i64::try_from(value).unwrap_or(i64::MAX);
        dict.set(key, &int_val.to_variant());
    };
    if let Some(limit) = summary.frames_limit {
        set_u64(dict, "frames_limit", limit);
    }
    if summary.title_input_edges > 0 {
        set_u64(dict, "title_input_edges", summary.title_input_edges);
    }
    if let Some(tick) = summary.title_handoff_shell_tick {
        set_u64(dict, "title_handoff_shell_tick", tick);
    }
    if let Some(tick) = summary.first_gameplay_shell_tick {
        set_u64(dict, "first_gameplay_shell_tick", tick);
    }
    if let Some(frame) = summary.first_gameplay_session_frame {
        set_u64(dict, "first_gameplay_session_frame", frame);
    }
    if let Some(pad) = summary.first_pad {
        dict.set("first_pad", &i64::from(pad.bits()).to_variant());
    }
    if let Some(pad) = summary.last_pad {
        dict.set("last_pad", &i64::from(pad.bits()).to_variant());
    }
    if let Some(tick) = summary.stop_shell_tick {
        set_u64(dict, "stop_shell_tick", tick);
    }
    if let Some(index) = summary.dropped_pad_at {
        set_u64(dict, "dropped_pad_at", index);
    }
    if include_consumed {
        set_u64(dict, "frames_consumed", summary.frames_consumed);
    }
    if let Some(checked) = summary.post_stop_callbacks_checked {
        set_u64(dict, "post_stop_callbacks_checked", checked);
    }
    if let Some(frames) = summary.post_stop_session_frames {
        set_u64(dict, "post_stop_session_frames", frames);
    }
    if let Some(acks) = summary.camp_save_acks {
        let mut array = Array::<i64>::new();
        for count in acks {
            array.push(i64::try_from(count).unwrap_or(i64::MAX));
        }
        dict.set("camp_save_acks", &array.to_variant());
    }
}

/// Single-owner lifecycle for a loaded tape and its [`TapeSequencer`].
#[derive(Default)]
enum FeedSlot {
    #[default]
    Empty,
    Loaded(Tape),
    Configured(Box<TapeSequencer>),
}

impl FeedSlot {
    fn tape(&self) -> Option<&Tape> {
        match self {
            Self::Empty => None,
            Self::Loaded(tape) => Some(tape),
            Self::Configured(sequencer) => Some(sequencer.tape()),
        }
    }

    fn sequencer(&self) -> Option<&TapeSequencer> {
        match self {
            Self::Configured(sequencer) => Some(sequencer),
            Self::Empty | Self::Loaded(_) => None,
        }
    }

    fn sequencer_mut(&mut self) -> Option<&mut TapeSequencer> {
        match self {
            Self::Configured(sequencer) => Some(sequencer),
            Self::Empty | Self::Loaded(_) => None,
        }
    }
}

#[derive(Default)]
struct TapeFeedState {
    slot: FeedSlot,
    probe_title: Option<TitleDriver>,
    error: String,
}

impl TapeFeedState {
    #[cfg(test)]
    fn load_tape(&mut self, tape: Tape) {
        self.slot = FeedSlot::Loaded(tape);
        self.probe_title = None;
        self.error.clear();
    }

    fn open_tape(&mut self, path: &str) -> bool {
        self.slot = FeedSlot::Empty;
        self.probe_title = None;
        self.error.clear();
        match std::fs::read_to_string(path)
            .map_err(|error| error.to_string())
            .and_then(|text| Tape::parse(&text).map_err(|error| error.to_string()))
        {
            Ok(tape) => {
                self.slot = FeedSlot::Loaded(tape);
                true
            }
            Err(error) => {
                self.error = format!("{path}: {error}");
                false
            }
        }
    }

    fn configure_replay(
        &mut self,
        stop_at: &str,
        drop_pad_at: &str,
        require_save_slot: &str,
    ) -> bool {
        self.error.clear();
        let tape = match std::mem::take(&mut self.slot) {
            FeedSlot::Empty => {
                self.error = "tape has not been opened".into();
                return false;
            }
            FeedSlot::Loaded(tape) => tape,
            FeedSlot::Configured(sequencer) => sequencer.into_tape(),
        };
        let config = match parse_replay_config(stop_at, drop_pad_at, require_save_slot) {
            Ok(config) => config,
            Err(error) => {
                self.slot = FeedSlot::Loaded(tape);
                self.error = error;
                return false;
            }
        };
        match TapeSequencer::try_new(tape, config) {
            Ok(sequencer) => {
                self.slot = FeedSlot::Configured(Box::new(sequencer));
                true
            }
            Err((tape, error)) => {
                self.slot = FeedSlot::Loaded(tape);
                self.error = match error {
                    TapeConfigError::InvalidStopAt { .. } => {
                        "PSIV_TAPE_STOP_AT must be a frame count within the tape".into()
                    }
                    other => other.to_string(),
                };
                false
            }
        }
    }

    fn expected_frames(&self) -> i64 {
        self.slot
            .sequencer()
            .map(|seq| i64::try_from(seq.summary().expected_frames).unwrap_or(i64::MAX))
            .unwrap_or(0)
    }

    fn step_with(&mut self, observe: impl FnOnce() -> Result<TapeObservation, String>) -> [i64; 4] {
        self.error.clear();
        let Some(sequencer) = self.slot.sequencer_mut() else {
            self.error = "tape replay sequencer is not configured".into();
            return [STEP_FAIL, 0, 0, 0];
        };
        let obs = match observe() {
            Ok(obs) => obs,
            Err(error) => {
                self.error = error;
                return [STEP_FAIL, 0, 0, 0];
            }
        };
        match sequencer.observe(obs) {
            Ok(action) => encode_step_action(action),
            Err(error) => {
                self.error = error.to_string();
                [STEP_FAIL, 0, 0, 0]
            }
        }
    }

    fn verify_paused_with(
        &mut self,
        observe: impl FnOnce() -> Result<TapeObservation, String>,
    ) -> bool {
        self.error.clear();
        let Some(sequencer) = self.slot.sequencer_mut() else {
            self.error = "tape replay sequencer is not configured".into();
            return false;
        };
        let obs = match observe() {
            Ok(obs) => obs,
            Err(error) => {
                self.error = error;
                return false;
            }
        };
        match sequencer.verify_paused(obs) {
            Ok(()) => true,
            Err(error) => {
                self.error = error.to_string();
                false
            }
        }
    }

    fn step_probe_title_with(
        &mut self,
        probe_slot: i32,
        observe: impl FnOnce() -> Result<TapeObservation, String>,
    ) -> i64 {
        self.error.clear();
        let Ok(slot) = usize::try_from(probe_slot) else {
            self.error = format!("invalid memory probe slot {probe_slot}");
            return PROBE_TITLE_FAIL;
        };
        let Some(goal) = TitleGoal::continue_slot(slot) else {
            self.error = format!("invalid memory probe slot {probe_slot}");
            return PROBE_TITLE_FAIL;
        };
        let obs = match observe() {
            Ok(obs) => obs,
            Err(error) => {
                self.error = error;
                return PROBE_TITLE_FAIL;
            }
        };
        match obs.session {
            TapeSessionState::NotReady => PROBE_TITLE_NOT_READY,
            TapeSessionState::Unobserved => {
                self.error = BOUNDARY_UNAVAILABLE_ERROR.to_owned();
                PROBE_TITLE_FAIL
            }
            TapeSessionState::Gameplay => {
                self.probe_title = None;
                PROBE_TITLE_GAMEPLAY
            }
            TapeSessionState::Title(title) => {
                let driver = self
                    .probe_title
                    .get_or_insert_with(|| TitleDriver::new(goal));
                if driver.goal() != goal {
                    *driver = TitleDriver::new(goal);
                }
                match driver.next_pad(title) {
                    Ok(pad) => i64::from(pad.bits()),
                    Err(error) => {
                        self.error = error.to_string();
                        PROBE_TITLE_FAIL
                    }
                }
            }
        }
    }

    fn reset_probe_title(&mut self) {
        self.probe_title = None;
    }

    fn report_summary(&self) -> Option<(TapeSummary, bool)> {
        self.slot
            .sequencer()
            .map(|seq| (seq.summary(), seq.is_frozen_or_terminal()))
    }

    fn last_error(&self) -> &str {
        self.error.as_str()
    }

    fn start_kind(&self) -> &'static str {
        match self.slot.tape().map(|tape| &tape.start) {
            Some(TapeStart::NewGame) => "new-game",
            Some(TapeStart::Save { .. }) => "save",
            None => "",
        }
    }

    fn frame_count_decimal(&self) -> String {
        self.slot
            .tape()
            .map(|tape| tape.pads.len().to_string())
            .unwrap_or_default()
    }

    fn save_hash_hex(&self) -> String {
        match self.slot.tape().map(|tape| &tape.start) {
            Some(TapeStart::Save { hash }) => format!("{hash:016x}"),
            _ => String::new(),
        }
    }

    fn matches_source_save(&mut self, bytes: &[u8]) -> bool {
        self.error.clear();
        let Some(Tape {
            start: TapeStart::Save { hash },
            ..
        }) = self.slot.tape()
        else {
            self.error = "tape does not start from a save".into();
            return false;
        };
        let actual = fnv1a64(bytes);
        if actual != *hash {
            self.error =
                format!("source save FNV mismatch: expected {hash:016x}, got {actual:016x}");
            return false;
        }
        true
    }
}

#[derive(GodotClass)]
#[class(base=RefCounted)]
pub(crate) struct TapeFeed {
    base: Base<RefCounted>,
    state: TapeFeedState,
}

#[godot_api]
impl IRefCounted for TapeFeed {
    fn init(base: Base<RefCounted>) -> Self {
        Self {
            base,
            state: TapeFeedState::default(),
        }
    }
}

#[godot_api]
impl TapeFeed {
    /// Returns the decision/status integer codes emitted by `step_boundary`
    /// and `step_probe_title` so GDScript shares one source of truth with Rust.
    #[func]
    fn step_codes(&self) -> VarDictionary {
        let mut dict = VarDictionary::new();
        for (name, value) in STEP_CODE_TABLE {
            dict.set(name, &value.to_variant());
        }
        dict
    }

    /// Parse the source file once, with the same codec campaign replay uses.
    #[func]
    fn open_tape(&mut self, path: GString) -> bool {
        self.state.open_tape(&path.to_string())
    }

    /// Configures the shared [`TapeSequencer`] over the loaded tape and
    /// optional replay selectors (`PSIV_TAPE_STOP_AT`, `PSIV_TAPE_DROP_AT`,
    /// `PSIV_TAPE_REQUIRE_SAVE_SLOT`).
    #[func]
    fn configure_replay(
        &mut self,
        stop_at: GString,
        drop_pad_at: GString,
        require_save_slot: GString,
    ) -> bool {
        self.state.configure_replay(
            &stop_at.to_string(),
            &drop_pad_at.to_string(),
            &require_save_slot.to_string(),
        )
    }

    #[func]
    fn expected_frames(&self) -> i64 {
        self.state.expected_frames()
    }

    /// Advances the shared [`TapeSequencer`] using one guard-checked read-only
    /// [`TapeObservation`] directly from `field`. Returns
    /// `[kind, arg1, arg2, arg3]`.
    #[func]
    fn step_boundary(&mut self, field: Gd<Field>) -> PackedInt64Array {
        PackedInt64Array::from(self.state.step_with(|| observe_field(&field)))
    }

    /// Verifies that stepping stayed paused during a frame-addressed
    /// observation capture, reading the guard-checked [`TapeObservation`]
    /// directly from `field`.
    #[func]
    fn verify_paused(&mut self, field: Gd<Field>) -> bool {
        self.state.verify_paused_with(|| observe_field(&field))
    }

    /// Drives the retail title screen for Godot's RSS memory bracket probe
    /// using the shared [`TitleDriver`] and a direct guard-checked
    /// [`TapeObservation`] from `field`. Returns `0..=255` pad byte while on
    /// title, `-1` once in gameplay, `-2` while session is not ready, or `-3`
    /// on error (see `last_error()`).
    #[func]
    fn step_probe_title(&mut self, field: Gd<Field>, probe_slot: i32) -> i64 {
        self.state
            .step_probe_title_with(probe_slot, || observe_field(&field))
    }

    /// Resets the RSS memory bracket's [`TitleDriver`] edge state.
    #[func]
    fn reset_probe_title(&mut self) {
        self.state.reset_probe_title();
    }

    /// Returns the sequencer-owned telemetry fields for `native.json`.
    #[func]
    fn report_fields(&self) -> VarDictionary {
        let mut dict = VarDictionary::new();
        if let Some((summary, include_consumed)) = self.state.report_summary() {
            populate_report_dict(&mut dict, summary, include_consumed);
        }
        dict
    }

    #[func]
    fn last_error(&self) -> GString {
        GString::from(self.state.last_error())
    }

    #[func]
    fn start_kind(&self) -> GString {
        GString::from(self.state.start_kind())
    }

    #[func]
    fn frame_count_decimal(&self) -> GString {
        GString::from(self.state.frame_count_decimal().as_str())
    }

    #[func]
    fn save_hash_hex(&self) -> GString {
        GString::from(self.state.save_hash_hex().as_str())
    }

    /// The caller verifies the source bytes before copying them into an
    /// isolated slot. This is the same FNV function campaign replay uses.
    #[func]
    fn matches_source_save(&mut self, bytes: PackedByteArray) -> bool {
        self.state.matches_source_save(bytes.as_slice())
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::HashSet;
    use std::rc::Rc;

    use psiv_frame::harness::{HarnessStepper, TapeTitleState};
    use psiv_frame::presenter::PresentationState;
    use psiv_runtime::{Button, Pad, TitlePhase, TitleWindow};

    use super::*;
    use crate::debug::guarded_tape_observation;

    #[test]
    fn replay_config_parsing_and_configure_fail_closed() {
        assert_eq!(
            parse_replay_config("", "", ""),
            Ok(TapeReplayConfig::default())
        );
        assert_eq!(
            parse_replay_config("12", "3", "0"),
            Ok(TapeReplayConfig {
                stop_at: Some(12),
                drop_pad_at: Some(3),
                require_save_slot: Some(0),
                ..TapeReplayConfig::default()
            })
        );
        assert!(parse_replay_config("abc", "", "").is_err());
        assert!(parse_replay_config("", "-1", "").is_err());
        assert!(parse_replay_config("", "", "nope").is_err());

        let mut feed = TapeFeedState::default();
        assert!(!feed.configure_replay("", "", ""));
        assert_eq!(feed.last_error(), "tape has not been opened");

        feed.load_tape(Tape {
            start: TapeStart::NewGame,
            pads: vec![Button::Right.bit()],
        });
        assert!(!feed.configure_replay("x", "", ""));
        assert_eq!(feed.expected_frames(), 0);
        assert!(feed.configure_replay("", "", ""));
        let original = feed.slot.tape().unwrap().pads.as_ptr();
        assert!(feed.configure_replay("1", "", ""));
        assert_eq!(feed.slot.tape().unwrap().pads.as_ptr(), original);
        assert_eq!(feed.expected_frames(), 1);
        assert!(!feed.configure_replay("2", "", ""));
        assert_eq!(
            feed.last_error(),
            "PSIV_TAPE_STOP_AT must be a frame count within the tape"
        );
        assert_eq!(feed.expected_frames(), 0);
        assert!(feed.configure_replay("1", "0", ""), "{}", feed.last_error());
        assert_eq!(feed.slot.tape().unwrap().pads.as_ptr(), original);
        assert!(!feed.configure_replay("1", "1", ""));
        assert_eq!(feed.expected_frames(), 0);
        assert!(feed.configure_replay("", "", ""), "{}", feed.last_error());
        assert_eq!(feed.slot.tape().unwrap().pads.as_ptr(), original);
    }

    #[test]
    fn step_action_encoding_and_code_table_cover_every_decision() {
        assert_eq!(encode_step_action(TapeAction::Wait), [STEP_WAIT, 0, 0, 0]);
        assert_eq!(
            encode_step_action(TapeAction::ApplyTitlePad(Pad::from_bits(0x80))),
            [STEP_TITLE_PAD, 0x80, 0, 0]
        );
        assert_eq!(
            encode_step_action(TapeAction::Handoff {
                shell_tick: 10,
                next: TapeNext::ApplyPad {
                    index: 0,
                    pad: Pad::from_bits(0x20),
                    dropped: false,
                },
            }),
            [STEP_HANDOFF, NEXT_APPLY_PAD, 0x20, 0]
        );
        assert_eq!(
            encode_step_action(TapeAction::Handoff {
                shell_tick: 10,
                next: TapeNext::Freeze,
            }),
            [STEP_HANDOFF, NEXT_FREEZE, 0, 0]
        );
        assert_eq!(
            encode_step_action(TapeAction::FrameConsumed {
                consumed: 5,
                actual_pad: Pad::from_bits(0x08),
                shell_tick: 15,
                next: TapeNext::Freeze,
            }),
            [STEP_CONSUMED, 5, NEXT_FREEZE, 0]
        );
        assert_eq!(
            encode_step_action(TapeAction::Finish),
            [STEP_FINISH, 0, 0, 0]
        );

        let names: HashSet<&str> = STEP_CODE_TABLE.iter().map(|(name, _)| *name).collect();
        assert_eq!(names.len(), STEP_CODE_TABLE.len());
        let step_codes: HashSet<i64> = [
            STEP_FAIL,
            STEP_WAIT,
            STEP_TITLE_PAD,
            STEP_HANDOFF,
            STEP_CONSUMED,
            STEP_FINISH,
        ]
        .into_iter()
        .collect();
        assert_eq!(step_codes.len(), 6);
        assert_ne!(NEXT_APPLY_PAD, NEXT_FREEZE);
        let probe_codes: HashSet<i64> = [
            PROBE_TITLE_FAIL,
            PROBE_TITLE_NOT_READY,
            PROBE_TITLE_GAMEPLAY,
        ]
        .into_iter()
        .collect();
        assert_eq!(probe_codes.len(), 3);
        assert!(probe_codes.iter().all(|&code| code < 0));
    }

    #[test]
    fn guarded_tape_observation_respects_native_tape_gate_and_borrow_guard() {
        let harness = HarnessStepper::default();
        let presenter = Rc::new(RefCell::new(PresentationState::default()));

        assert_eq!(
            guarded_tape_observation(false, &harness, None, &presenter),
            None
        );

        {
            let _borrowed = presenter.borrow_mut();
            assert_eq!(
                guarded_tape_observation(true, &harness, None, &presenter),
                None
            );
        }

        assert_eq!(
            guarded_tape_observation(true, &harness, None, &presenter),
            Some(TapeObservation {
                session_stamp: None,
                gameplay_frames: 0,
                last_pad: None,
                camp_save_writes: [0, 0, 0],
                session: TapeSessionState::NotReady,
                shell_tick: 0,
            })
        );

        let mut feed = TapeFeedState::default();
        feed.load_tape(Tape {
            start: TapeStart::NewGame,
            pads: vec![Button::Right.bit()],
        });
        assert!(feed.configure_replay("", "", ""));

        let gated = || {
            guarded_tape_observation(false, &harness, None, &presenter)
                .ok_or_else(|| BOUNDARY_UNAVAILABLE_ERROR.to_owned())
        };
        assert_eq!(feed.step_with(gated), [STEP_FAIL, 0, 0, 0]);
        assert_eq!(feed.last_error(), BOUNDARY_UNAVAILABLE_ERROR);
        assert!(!feed.verify_paused_with(gated));
        assert_eq!(feed.last_error(), BOUNDARY_UNAVAILABLE_ERROR);
        assert_eq!(feed.step_probe_title_with(0, gated), PROBE_TITLE_FAIL);
        assert_eq!(feed.last_error(), BOUNDARY_UNAVAILABLE_ERROR);
    }

    fn sandbox_stamp() -> psiv_runtime::SessionStamp {
        let data = psiv_data::GameData::load(&psiv_testkit::sandbox_pack()).unwrap();
        psiv_runtime::Session::start(data)
            .field()
            .unwrap()
            .state_stamp()
    }

    #[test]
    fn typed_feed_controls_cover_handoff_consumed_pause_freeze_and_rejections() {
        let mut feed = TapeFeedState::default();
        assert_eq!(
            feed.step_with(|| unreachable!("unconfigured feed must not observe")),
            [STEP_FAIL, 0, 0, 0]
        );
        assert_eq!(feed.last_error(), "tape replay sequencer is not configured");
        assert!(!feed.verify_paused_with(|| unreachable!("unconfigured feed must not observe")));

        let pad0 = Button::Right.bit();
        let pad1 = Button::Down.bit();
        feed.load_tape(Tape {
            start: TapeStart::NewGame,
            pads: vec![pad0, pad1],
        });
        assert!(feed.configure_replay("", "", ""));
        assert_eq!(feed.expected_frames(), 2);
        assert_eq!(feed.start_kind(), "new-game");
        assert_eq!(feed.frame_count_decimal(), "2");

        let stamp = sandbox_stamp();
        let obs = |gameplay_frames, last_pad, session, shell_tick| {
            Ok(TapeObservation {
                session_stamp: (session != TapeSessionState::NotReady).then_some(stamp),
                gameplay_frames,
                last_pad,
                camp_save_writes: [0, 0, 0],
                session,
                shell_tick,
            })
        };

        assert_eq!(
            feed.step_with(|| obs(0, None, TapeSessionState::NotReady, 0)),
            [STEP_WAIT, 0, 0, 0]
        );
        let title = TapeSessionState::Title(TapeTitleState {
            phase: TitlePhase::PressStart,
            window: TitleWindow::None,
            cursor: 0,
        });
        assert_eq!(
            feed.step_with(|| obs(0, None, title, 1)),
            [STEP_TITLE_PAD, i64::from(Button::Start.bit()), 0, 0]
        );
        assert_eq!(
            feed.step_with(|| obs(0, None, title, 2)),
            [STEP_TITLE_PAD, 0, 0, 0]
        );
        assert_eq!(
            feed.step_with(|| obs(0, None, TapeSessionState::Gameplay, 3)),
            [STEP_HANDOFF, NEXT_APPLY_PAD, i64::from(pad0), 0]
        );
        assert_eq!(
            feed.step_with(|| obs(1, Some(Pad::from_bits(pad0)), TapeSessionState::Gameplay, 4)),
            [STEP_CONSUMED, 1, NEXT_APPLY_PAD, i64::from(pad1)]
        );
        assert!(feed.verify_paused_with(|| obs(
            1,
            Some(Pad::from_bits(pad0)),
            TapeSessionState::Gameplay,
            4,
        )));
        assert_eq!(
            feed.step_with(|| obs(2, Some(Pad::from_bits(pad1)), TapeSessionState::Gameplay, 5)),
            [STEP_CONSUMED, 2, NEXT_FREEZE, 0]
        );
        assert_eq!(
            feed.step_with(|| obs(2, Some(Pad::from_bits(pad1)), TapeSessionState::Gameplay, 5)),
            [STEP_WAIT, 0, 0, 0]
        );
        assert_eq!(
            feed.step_with(|| obs(2, Some(Pad::from_bits(pad1)), TapeSessionState::Gameplay, 5)),
            [STEP_FINISH, 0, 0, 0]
        );
        let (summary, include_consumed) = feed.report_summary().expect("configured sequencer");
        assert!(include_consumed);
        assert_eq!(summary.frames_consumed, 2);

        // Negative control: stepping while paused fails verify_paused.
        let mut paused_feed = TapeFeedState::default();
        paused_feed.load_tape(Tape {
            start: TapeStart::NewGame,
            pads: vec![pad0, pad1],
        });
        assert!(paused_feed.configure_replay("", "", ""));
        assert_eq!(
            paused_feed.step_with(|| obs(0, None, TapeSessionState::Gameplay, 1)),
            [STEP_HANDOFF, NEXT_APPLY_PAD, i64::from(pad0), 0]
        );
        assert_eq!(
            paused_feed.step_with(|| obs(
                1,
                Some(Pad::from_bits(pad0)),
                TapeSessionState::Gameplay,
                2
            )),
            [STEP_CONSUMED, 1, NEXT_APPLY_PAD, i64::from(pad1)]
        );
        assert!(!paused_feed.verify_paused_with(|| obs(
            1,
            Some(Pad::from_bits(pad0)),
            TapeSessionState::Gameplay,
            3,
        )));
        assert!(!paused_feed.last_error().is_empty());

        // Negative control: save-start metadata and FNV verification stay intact
        // after configure_replay moves the Tape into TapeSequencer without cloning.
        let save_bytes = b"psiv-save-slot-fixture";
        let hash = fnv1a64(save_bytes);
        let mut save_feed = TapeFeedState::default();
        save_feed.load_tape(Tape {
            start: TapeStart::Save { hash },
            pads: vec![pad0],
        });
        assert!(save_feed.configure_replay("", "", ""));
        assert_eq!(save_feed.start_kind(), "save");
        assert_eq!(save_feed.save_hash_hex(), format!("{hash:016x}"));
        assert!(save_feed.matches_source_save(save_bytes));
        assert!(!save_feed.matches_source_save(b"tampered"));
        assert!(save_feed.last_error().contains("FNV mismatch"));

        // Negative control: wrong consumed pad fails closed.
        assert_eq!(
            save_feed.step_with(|| obs(0, None, TapeSessionState::Gameplay, 0)),
            [STEP_HANDOFF, NEXT_APPLY_PAD, i64::from(pad0), 0]
        );
        assert_eq!(
            save_feed.step_with(|| obs(1, Some(Pad::NEUTRAL), TapeSessionState::Gameplay, 1)),
            [STEP_FAIL, 0, 0, 0]
        );
        assert!(!save_feed.last_error().is_empty());
    }

    #[test]
    fn probe_title_controls_drive_slot_and_fail_closed() {
        let mut feed = TapeFeedState::default();
        assert_eq!(
            feed.step_probe_title_with(-1, || unreachable!("invalid slot must not observe")),
            PROBE_TITLE_FAIL
        );
        assert!(feed.last_error().contains("invalid memory probe slot"));
        assert_eq!(
            feed.step_probe_title_with(3, || unreachable!("invalid slot must not observe")),
            PROBE_TITLE_FAIL
        );

        let stamp = sandbox_stamp();
        let obs = |session| {
            Ok(TapeObservation {
                session_stamp: (session != TapeSessionState::NotReady).then_some(stamp),
                gameplay_frames: 0,
                last_pad: None,
                camp_save_writes: [0, 0, 0],
                session,
                shell_tick: 0,
            })
        };

        assert_eq!(
            feed.step_probe_title_with(2, || obs(TapeSessionState::NotReady)),
            PROBE_TITLE_NOT_READY
        );
        let menu = TapeSessionState::Title(TapeTitleState {
            phase: TitlePhase::Menu,
            window: TitleWindow::SaveOptions,
            cursor: 0,
        });
        assert_eq!(
            feed.step_probe_title_with(2, || obs(menu)),
            i64::from(Button::Start.bit())
        );
        assert_eq!(feed.step_probe_title_with(2, || obs(menu)), 0);

        let slots = TapeSessionState::Title(TapeTitleState {
            phase: TitlePhase::Slots,
            window: TitleWindow::Slots,
            cursor: 0,
        });
        assert_eq!(
            feed.step_probe_title_with(2, || obs(slots)),
            i64::from(Button::Down.bit())
        );
        feed.reset_probe_title();
        assert_eq!(
            feed.step_probe_title_with(2, || obs(slots)),
            i64::from(Button::Down.bit())
        );
        assert_eq!(
            feed.step_probe_title_with(2, || obs(TapeSessionState::Gameplay)),
            PROBE_TITLE_GAMEPLAY
        );
    }
}
