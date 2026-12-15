//! Tracked session state owner and opaque [`SessionStamp`].
//!
//! [`Session`] holds its [`SessionStamp`] alongside a private [`SessionCore`].
//! Both fields are private to this module: every other `impl Session` block in
//! `session/` reads through [`Session::core`] and mutates through
//! [`Session::core_mut`], which unconditionally advances
//! [`SessionStamp::revision`]. Only the five non-presentation setters in this
//! module mutate `self.core` directly without invalidating the stamp.

use std::num::NonZeroU64;
use std::sync::atomic::{AtomicU64, Ordering};

use psiv_core::BattleRngMode;
use psiv_data::TextSpeed;

use super::SessionCore;

static NEXT_SESSION_ID: AtomicU64 = AtomicU64::new(1);

fn next_session_id() -> NonZeroU64 {
    let id = NEXT_SESSION_ID.fetch_add(1, Ordering::Relaxed);
    NonZeroU64::new(id).expect("session id counter overflow")
}

/// Opaque identity and monotonic mutation stamp for a [`Session`].
///
/// Two stamps compare equal if and only if they were read from the same
/// `Session` instance with no intervening presentation-visible mutation.
///
/// - **Move-invariant:** stored by value inside the `Session`, never derived
///   from a raw memory address, so moving a `Session` preserves its stamp and
///   constructing a new `Session` in reused storage never aliases an old stamp.
/// - **Gameplay-neutral:** private fields with no numeric accessor or ordering,
///   never consulted by gameplay, RNG, saves, clocks or serialization.
///
/// External crates cannot inspect or forge a stamp's fields:
///
/// ```compile_fail
/// # fn forge(stamp: psiv_runtime::SessionStamp) -> u64 {
/// stamp.revision
/// # }
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionStamp {
    id: NonZeroU64,
    revision: u64,
    emitted: u64,
}

impl SessionStamp {
    /// True across revisions of the same session, including after a move.
    #[must_use]
    pub fn same_session(self, other: Self) -> bool {
        self.id == other.id
    }

    /// True if no output frame was emitted between the two observations.
    /// Debug hooks and other direct mutations can still change the revision.
    #[must_use]
    pub fn same_frame(self, other: Self) -> bool {
        self.same_session(other) && self.emitted == other.emitted
    }

    /// True before the session has returned its first output frame.
    #[must_use]
    pub fn before_first_frame(self) -> bool {
        self.emitted == 0
    }

    /// An observer may consume the next output, or apply synthetic events
    /// to the current one. It may never omit an intervening frame's events.
    #[must_use]
    pub fn can_observe_after(self, previous: Option<Self>) -> bool {
        match previous {
            None => self.emitted <= 1,
            Some(prior) => {
                self.same_frame(prior)
                    || (self.same_session(prior)
                        && prior.emitted.checked_add(1) == Some(self.emitted))
            }
        }
    }

    fn fresh() -> Self {
        Self {
            id: next_session_id(),
            revision: 0,
            emitted: 0,
        }
    }

    fn bump(&mut self) {
        self.revision = self
            .revision
            .checked_add(1)
            .expect("session revision counter overflow");
    }
}

/// The cartridge's main loop: the runtime, the latches, the modes and one frame.
pub struct Session {
    stamp: SessionStamp,
    core: SessionCore,
}

impl Session {
    pub(super) fn from_core(core: SessionCore) -> Self {
        Self {
            stamp: SessionStamp::fresh(),
            core,
        }
    }

    /// Opaque identity and monotonic mutation stamp for presentation sync.
    #[must_use]
    pub const fn state_stamp(&self) -> SessionStamp {
        self.stamp
    }

    pub(super) fn record_emission(&mut self) -> SessionStamp {
        self.stamp.emitted = self
            .stamp
            .emitted
            .checked_add(1)
            .expect("session frame counter overflow");
        self.stamp
    }

    /// Read-only access to the session's state.
    ///
    /// Neither [`SessionCore`] nor [`crate::Runtime`] uses interior mutability,
    /// so shared references cannot alter presentation-visible state.
    pub(super) fn core(&self) -> &SessionCore {
        &self.core
    }

    /// Mutable access to the session's state. Unconditionally advances
    /// [`SessionStamp::revision`] before returning `&mut SessionCore`.
    pub(super) fn core_mut(&mut self) -> &mut SessionCore {
        self.stamp.bump();
        &mut self.core
    }

    /// The debug harness's switch: with it on, a scene's dialogue lines are
    /// acknowledged without opening a window.
    ///
    /// Non-presentation setter: alters only future [`Session::frame`] dialogue
    /// routing, never the currently rendered frame.
    pub fn set_scene_dialogue_autoclose(&mut self, on: bool) {
        self.core.scene_dialogue_autoclose = on;
    }

    /// The debug harness's switch: with it on, the title walks its phases with
    /// synthetic accepts and selects START, so the new-game handoff is
    /// testable without an input device (`PSIV_DEBUG_TITLE_AUTOSTART`).
    ///
    /// Non-presentation setter: alters only future title frames, never the
    /// currently rendered frame.
    pub fn set_title_autostart(&mut self, on: bool) {
        self.core.title_autostart = on;
    }

    /// The active battle PRNG strategy (`RetailFeel`, `Fair`, or `Seeded(seed)`).
    #[must_use]
    pub fn battle_rng_mode(&self) -> BattleRngMode {
        self.core.battle_rng_mode
    }

    /// Selects the battle RNG mode (`RetailFeel`, `Fair`, or `Seeded(seed)`),
    /// applying it immediately and preserving it across front-door rebuilds.
    /// Re-applying the already-active mode and seed preserves live RNG state.
    ///
    /// Non-presentation QoL setter: alters only future battle rolls, never the
    /// currently rendered frame, so paused/options updates in the shell do not
    /// falsely invalidate an observed frozen frame.
    pub fn set_battle_rng(&mut self, mode: BattleRngMode) {
        self.core.battle_rng_mode = mode;
        self.core.runtime.set_battle_rng(mode);
    }

    /// The active dialogue text reveal speed (`Retail`, `Fast`, or `Instant`).
    #[must_use]
    pub fn text_speed(&self) -> TextSpeed {
        self.core.text_speed
    }

    /// Selects the opt-in dialogue text reveal speed (`Retail`, `Fast`, or
    /// `Instant`), applying it immediately and preserving it across front-door
    /// rebuilds.
    ///
    /// Non-presentation QoL setter: alters only future dialogue reveal ticks,
    /// never the currently rendered frame, so `sync_qol_settings` on boot or
    /// while paused does not falsely invalidate an observed frame.
    pub fn set_text_speed(&mut self, speed: TextSpeed) {
        self.core.text_speed = speed;
        self.core.runtime.set_text_speed(speed);
    }

    /// Blocks the confirm press until the pad releases it.
    ///
    /// The session's own modes hand the field back this way: the press that
    /// closed a camp menu, left the game-over fade or opened the title must not
    /// read as a talk on the next field frame. A driver that answers a window
    /// outside the session's own flow — a replay harness handing the field back
    /// after a fixture — uses it the same way.
    ///
    /// Non-presentation input-latch setter: swallows held confirm on future
    /// field frames without changing the currently rendered frame.
    pub fn block_accept(&mut self) {
        self.core.accept_blocked = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pad::{Button, Pad};
    use psiv_core::{SceneOp, SceneRunner, StepFrames};

    fn sandbox_session() -> Session {
        let data =
            psiv_data::GameData::load(&psiv_testkit::sandbox_pack()).expect("sandbox pack loads");
        Session::start(data).field().expect("sandbox field boots")
    }

    #[test]
    fn distinct_sessions_and_reused_storage_never_share_a_stamp() {
        let a = sandbox_session();
        let b = sandbox_session();
        assert_ne!(
            a.state_stamp(),
            b.state_stamp(),
            "independent sessions must have distinct stamps even at tick 0"
        );

        let mut slot = sandbox_session();
        let first_stamp = slot.state_stamp();
        slot = sandbox_session();
        assert_ne!(
            first_stamp,
            slot.state_stamp(),
            "replacing a session in the same storage slot must never alias its stamp"
        );
    }

    #[test]
    fn moving_a_session_preserves_its_stamp() {
        let session = sandbox_session();
        let original = session.state_stamp();

        let moved = session;
        assert_eq!(moved.state_stamp(), original);

        let boxed = Box::new(moved);
        assert_eq!(boxed.state_stamp(), original);

        let opt = Some(*boxed);
        assert_eq!(opt.as_ref().unwrap().state_stamp(), original);
    }

    #[test]
    fn state_mutations_bump_stamp_while_qol_and_no_op_calls_preserve_it() {
        let mut session = sandbox_session();
        let base = session.state_stamp();

        // Non-presentation QoL config, input-latch setters and failed no-op
        // mutators preserve the stamp.
        session.set_text_speed(TextSpeed::Fast);
        session.set_battle_rng(BattleRngMode::Fair);
        session.set_scene_dialogue_autoclose(true);
        session.set_title_autostart(true);
        session.block_accept();
        session.abort_battle();
        assert!(!session.open_shop_counter(usize::MAX));
        assert!(!session.open_world_map());
        assert_eq!(
            session.state_stamp(),
            base,
            "non-presentation setters and no-op mutators must preserve stamp"
        );

        // Unobserved camp open bumps stamp even without advancing main_frame_count.
        let mfc_before = session.main_frame_count();
        assert!(session.open_camp_menu());
        let after_open = session.state_stamp();
        assert_eq!(session.main_frame_count(), mfc_before);
        assert_ne!(after_open, base);

        // Frame advances stamp.
        let _ = session.frame(Pad::NEUTRAL);
        let after_frame = session.state_stamp();
        assert_ne!(after_frame, after_open);

        // Early-return camp close bumps stamp even when main_frame_count does not change.
        let mfc_before_close = session.main_frame_count();
        let _ = session.frame(Pad::new(Button::Cancel));
        assert!(session.camp_view().is_none());
        assert_eq!(session.main_frame_count(), mfc_before_close);
        assert_ne!(session.state_stamp(), after_frame);
    }

    #[test]
    fn refused_camp_open_during_scene_preserves_stamp_and_core_mut_bumps_it() {
        let mut session = sandbox_session();
        let before = session.state_stamp();

        // Any core_mut() access unconditionally bumps the stamp.
        session.core_mut().runtime.scene = Some(SceneRunner::new(
            &[SceneOp::Wait(1)],
            Vec::new(),
            StepFrames::default(),
        ));
        let during_scene = session.state_stamp();
        assert_ne!(during_scene, before);
        assert!(session.runtime().scene_active());

        // Refused camp open while a scene runs is a no-op and preserves the stamp.
        assert!(!session.open_camp_menu());
        assert!(session.camp_view().is_none());
        assert_eq!(
            session.state_stamp(),
            during_scene,
            "failed open_camp_menu during active scene must preserve stamp"
        );
    }

    #[test]
    fn query_methods_remain_inherent_session_items() {
        let session = Some(sandbox_session());
        assert!(session.as_ref().map(Session::runtime).is_some());
        assert!(session.as_ref().map(Session::activity).is_some());
        assert!(session.as_ref().and_then(Session::title).is_none());
        assert!(session.as_ref().and_then(Session::camp_view).is_none());
        assert!(session.as_ref().and_then(Session::shop_view).is_none());
        assert!(session.as_ref().and_then(Session::job_board_view).is_none());
        assert!(
            session
                .as_ref()
                .and_then(Session::destination_view)
                .is_none()
        );
        assert!(session.as_ref().map(Session::main_frame_count).is_some());
        assert!(!session.as_ref().is_some_and(Session::battle_active));
        assert!(!session.as_ref().is_some_and(Session::game_over_active));
    }
}
