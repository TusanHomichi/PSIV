//! Observe Cutscene_MeetingRika without advancing dialogue or choosing input.
//!
//! The event, temporary object and final flag come from the scene script in
//! psiv-core's next_arc_followup. The twenty-tick age threshold and timeout are
//! observation criteria carried forward from the native fixture.

use std::collections::BTreeSet;

use psiv_core::Flag;
use psiv_runtime::Session;

use super::probe::CompletedTick;
use crate::presenter::PresentationState;

/// Debug event for the isolated BioPlant meeting.
pub const MEETING_RIKA_EVENT: u16 = 0x8007;

const HOLT_EXIT: u16 = 0x194;
const JOINED: Flag = Flag::event(0x35);
const MAX_TICKS: u64 = 30_000;

/// All unique dismissible pages, Holt’s active exit object and the first
/// settled field frame after the join. Consecutive frames are mandatory.
#[derive(Default)]
pub struct MeetingRikaProbe {
    observed: CompletedTick,
    pages: BTreeSet<(u8, Vec<String>)>,
    saw_exit: bool,
    complete: bool,
}

impl MeetingRikaProbe {
    /// Whether the join flag is set and presentation has returned to the field.
    #[must_use]
    pub fn complete(&self) -> bool {
        self.complete
    }

    /// Return the labels due on this completed presentation tick, in order.
    /// Two observations can be due on the same tick.
    pub fn observe(
        &mut self,
        session: &Session,
        state: &PresentationState,
    ) -> Result<Vec<String>, String> {
        if self.complete {
            return Err("meeting sequence is already complete".into());
        }
        let next = self.observed.next(session, state, "meeting")?;
        let rt = session.runtime();
        let page = rt
            .dialogue_view()
            .filter(|view| view.dismissable)
            .map(|view| (view.tree, view.lines));
        let exit = state.visuals().temporary_draws().values().any(|object| {
            object.frames_left > 0 && object.object_id == HOLT_EXIT && object.elapsed >= 20
        });
        let done = !rt.scene_active()
            && state.display().transition().is_none()
            && !rt.dialogue_open()
            && rt.game().is_set(JOINED);
        self.observed = next;
        self.record(state.tick(), page, exit, done)
    }

    fn record(
        &mut self,
        tick: u64,
        page: Option<(u8, Vec<String>)>,
        exit: bool,
        done: bool,
    ) -> Result<Vec<String>, String> {
        let mut labels = Vec::new();
        if page.is_some_and(|key| self.pages.insert(key)) {
            labels.push(format!("dialogue-{:03}", self.pages.len()));
        }
        if exit && !self.saw_exit {
            self.saw_exit = true;
            labels.push("holt-exit".into());
        }
        if done {
            if self.pages.is_empty() || !self.saw_exit {
                return Err("meeting finished without both dialogue and the Holt exit".into());
            }
            self.complete = true;
            labels.push("fixture-complete".into());
        } else if tick >= MAX_TICKS {
            return Err(format!("meeting did not complete in {MAX_TICKS} ticks"));
        }
        Ok(labels)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identical_ready_pages_deduplicate_across_gaps_but_both_tree_and_lines_matter() {
        let mut probe = MeetingRikaProbe::default();
        let page = |tree, line: &str| Some((tree, vec![line.to_owned()]));
        assert_eq!(
            probe.record(1, page(7, "one"), false, false).unwrap(),
            ["dialogue-001"]
        );
        assert!(probe.record(2, None, false, false).unwrap().is_empty());
        assert_eq!(
            probe.record(3, page(8, "one"), true, false).unwrap(),
            ["dialogue-002", "holt-exit"]
        );
        assert!(
            probe
                .record(4, page(7, "one"), true, false)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            probe.record(5, page(8, "two"), false, false).unwrap(),
            ["dialogue-003"]
        );
        assert!(!probe.complete());
        assert_eq!(
            probe.record(6, None, true, true).unwrap(),
            ["fixture-complete"]
        );
        assert!(probe.complete());
    }

    #[test]
    fn the_join_flag_alone_or_a_stalled_scene_cannot_complete_the_proof() {
        for (page, exit) in [
            (None, false),
            (None, true),
            (Some((1, vec!["page".into()])), false),
        ] {
            let mut probe = MeetingRikaProbe::default();
            assert!(probe.record(1, page, exit, true).is_err());
            assert!(!probe.complete());
        }
        let mut probe = MeetingRikaProbe::default();
        assert!(
            probe
                .record(MAX_TICKS - 1, None, false, false)
                .unwrap()
                .is_empty()
        );
        assert!(probe.record(MAX_TICKS, None, false, false).is_err());
        assert!(!probe.complete());
    }
}
