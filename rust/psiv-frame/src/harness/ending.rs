//! Observe the two ending sequences on completed presentation ticks.
//! The staff plane takes four DMA transfers. During credits the same colours
//! recur at different scroll positions, so match the registers as well.

use psiv_data::ending::{CREDITS_PHASES, CreditsState, Phase, STAFF_PHASES, StaffState};
use psiv_runtime::{Session, SessionStamp};
use serde_json::Value;

use crate::presenter::PresentationState;

/// Shared event used to enter the two ending capture sequences.
pub const ENDING_EVENT: u16 = 0x8021;

/// A matched phase with the values sampled before rendering.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EndingCapture {
    /// Completed presentation tick to render without advancing the session.
    pub tick: u64,
    sample: Sample,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Sample {
    Staff(Phase<StaffState>),
    Credits(Phase<CreditsState>),
}

impl EndingCapture {
    /// File basename expected by the native comparison plan.
    #[must_use]
    pub fn label(&self) -> &'static str {
        match &self.sample {
            Sample::Staff(phase) => phase.label,
            Sample::Credits(phase) => phase.label,
        }
    }

    /// Build a captures.json row with the actual readback dimensions.
    #[must_use]
    pub fn row(&self, viewport: [u32; 2]) -> Value {
        let mut row = match self.sample {
            Sample::Staff(phase) => serde_json::json!(phase),
            Sample::Credits(phase) => serde_json::json!(phase),
        };
        row["tick"] = self.tick.into();
        row["viewport"] = viewport.into();
        row
    }
}

enum Sequence {
    Staff { visible_frames: u64 },
    Credits,
}

/// A single run bound to one unbroken sequence of session outputs.
pub struct EndingProbe {
    sequence: Sequence,
    next: usize,
    tick: u64,
    previous: Option<(u64, SessionStamp)>,
}

impl EndingProbe {
    /// Start looking for the staff roll from the first presentation tick.
    #[must_use]
    pub fn staff() -> Self {
        Self::new(Sequence::Staff { visible_frames: 0 })
    }

    /// Start looking for the credits from the first presentation tick.
    #[must_use]
    pub fn credits() -> Self {
        Self::new(Sequence::Credits)
    }

    fn new(sequence: Sequence) -> Self {
        Self {
            sequence,
            next: 0,
            tick: 0,
            previous: None,
        }
    }

    /// Ordered image basenames for preflight of the complete capture set.
    #[must_use]
    pub fn labels(&self) -> Vec<&'static str> {
        match self.sequence {
            Sequence::Staff { .. } => STAFF_PHASES.map(|p| p.label).to_vec(),
            Sequence::Credits => CREDITS_PHASES.map(|p| p.label).to_vec(),
        }
    }

    /// All samples in this sequence have been observed.
    #[must_use]
    pub fn complete(&self) -> bool {
        self.next
            == match self.sequence {
                Sequence::Staff { .. } => STAFF_PHASES.len(),
                Sequence::Credits => CREDITS_PHASES.len(),
            }
    }

    /// Observe exactly once after each completed tick until the last match.
    /// A missed output or foreign session must never count towards a phase.
    pub fn observe(
        &mut self,
        session: &Session,
        state: &PresentationState,
    ) -> Result<Option<EndingCapture>, String> {
        if self.complete() {
            return Err("ending sequence is already complete".into());
        }
        let tick = state.tick();
        let stamp = session.state_stamp();
        let presenter = state.presenter_id();
        if tick != self.tick + 1
            || !state
                .observed_snapshot(session)
                .is_some_and(|snapshot| snapshot.emitted_frame)
            || self.previous.is_some_and(|(owner, _)| owner != presenter)
            || !stamp.can_observe_after(self.previous.map(|(_, stamp)| stamp))
        {
            return Err(format!(
                "expected the next completed ending tick after {}",
                self.tick
            ));
        }
        let words = state.cram().words();
        let sample = match &mut self.sequence {
            Sequence::Staff { visible_frames } => {
                let current = StaffState {
                    visible: state
                        .text_plane()
                        .has_visible_content(state.flight_caption()),
                    word47: words[47],
                };
                match_staff(tick, self.next, visible_frames, current)?.map(Sample::Staff)
            }
            Sequence::Credits => {
                let current = session.runtime().ending_credits().map(|view| CreditsState {
                    stage: view.stage,
                    text_counter: view.text_counter,
                    fg_y: view.fg_y_scroll,
                    bg_y: view.bg_y_scroll,
                    column_scroll: view.column_scroll,
                    word0: words[0],
                    word18: words[18],
                    word30: words[30],
                    word47: words[47],
                    word50: words[50],
                });
                match_credits(tick, self.next, current, || {
                    state.cram().live()
                        && words.iter().all(|&word| word == 0x0EEE)
                        && state.display().transition().is_none()
                })?
                .map(Sample::Credits)
            }
        };
        self.previous = Some((presenter, stamp));
        self.tick = tick;
        Ok(sample.map(|sample| {
            self.next += 1;
            EndingCapture { tick, sample }
        }))
    }
}

fn match_staff(
    tick: u64,
    next: usize,
    visible_frames: &mut u64,
    state: StaffState,
) -> Result<Option<Phase<StaffState>>, String> {
    let target = STAFF_PHASES[next];
    if tick > psiv_data::ending::STAFF_DEADLINE {
        return Err(format!(
            "staff did not reach {} by tick 45000",
            target.label
        ));
    }
    if state.visible {
        *visible_frames += 1;
    } else if !target.state.visible && state != target.state {
        // The driver freezes on the first clear. Waiting for a later white
        // frame would compare a different image.
        return Err(format!("wrong staff palette on first clear at tick {tick}"));
    }
    Ok(
        (*visible_frames >= 4 && state == target.state).then_some(Phase {
            label: target.label,
            state,
        }),
    )
}

fn match_credits(
    tick: u64,
    next: usize,
    state: Option<CreditsState>,
    live_white: impl FnOnce() -> bool,
) -> Result<Option<Phase<CreditsState>>, String> {
    let target = CREDITS_PHASES[next];
    if tick > psiv_data::ending::CREDITS_DEADLINE {
        return Err(format!(
            "credits did not reach {} by tick 62000",
            target.label
        ));
    }
    let Some(state) = state.filter(|state| *state == target.state) else {
        return Ok(None);
    };
    if target.label == "tone_white" && !live_white() {
        return Err(format!(
            "credits tone_white needs live white CRAM with no transition at tick {tick}"
        ));
    }
    Ok(Some(Phase {
        label: target.label,
        state,
    }))
}

#[cfg(test)]
mod tests;
