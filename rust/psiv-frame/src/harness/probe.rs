//! Link read-only probes to one uninterrupted series of presented frames.

use crate::presenter::PresentationState;
use psiv_runtime::{Session, SessionStamp};

#[derive(Default)]
pub(super) struct CompletedTick {
    tick: u64,
    previous: Option<(u64, SessionStamp)>,
}

impl CompletedTick {
    pub(super) fn next(
        &self,
        session: &Session,
        state: &PresentationState,
        sequence: &str,
    ) -> Result<Self, String> {
        let tick = state.tick();
        let stamp = session.state_stamp();
        let presenter = state.presenter_id();
        if self.tick.checked_add(1) != Some(tick)
            || !state
                .observed_snapshot(session)
                .is_some_and(|snapshot| snapshot.emitted_frame)
            || self.previous.is_some_and(|(owner, _)| owner != presenter)
            || !stamp.can_observe_after(self.previous.map(|(_, stamp)| stamp))
        {
            return Err(format!(
                "expected the next completed {sequence} tick after {}",
                self.tick
            ));
        }
        Ok(Self {
            tick,
            previous: Some((presenter, stamp)),
        })
    }
}
