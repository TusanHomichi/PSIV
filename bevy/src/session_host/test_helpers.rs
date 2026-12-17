use psiv_frame::presenter::{PresentationState, TickToken};
use psiv_runtime::{Frame, Pad};

use super::PsivSessionResource;

impl PsivSessionResource {
    pub(crate) fn set_defer_upload_for_test(&mut self, defer: bool) {
        self.defer_upload = defer;
    }

    pub(crate) fn begin_mid_tick_for_test(&mut self) -> TickToken {
        let activity = self.session.activity();
        self.presenter.begin_tick(Some(activity))
    }

    pub(crate) fn finish_mid_tick_for_test(&mut self, token: TickToken, pad: Pad) {
        let frame = self.session.frame(pad);
        let effects =
            self.presenter
                .observe_frame(token, &self.session, frame, &self.battle_assets);
        self.apply_step_effects(effects);
    }

    pub(crate) fn unobserved_session_step_for_test(&mut self, pad: Pad) {
        let _ = self.session.frame(pad);
    }

    pub(crate) fn start_debug_battle_and_step_for_test(&mut self, formation: u16) {
        let _ = self.session.debug_battle(formation);
        self.step_with_pad(Pad::NEUTRAL);
    }

    pub(crate) fn start_mounted_debug_battle_for_test(&mut self, formation: u16) {
        let battle = self.session.debug_battle(formation);
        let mut effects =
            self.presenter
                .observe_battle_frame(&self.battle_assets, &self.session, battle);
        self.presenter
            .recover_failed_battle(&mut self.session, &mut effects);
        self.apply_effect_side_effects(&effects);
        self.step_with_pad(Pad::NEUTRAL);
    }

    pub(crate) fn observe_synthetic_frame_for_test(&mut self, frame: Frame) {
        let token = self.presenter.begin_tick(Some(self.session.activity()));
        let effects = self.presenter.observe_synthetic_frame(
            token,
            &self.session,
            frame,
            &self.battle_assets,
        );
        self.apply_step_effects(effects);
    }

    pub(crate) fn clear_latched_step_error_for_test(&mut self) {
        self.latched_step_error = None;
    }

    pub(crate) fn presenter_mut_for_test(&mut self) -> &mut PresentationState {
        &mut self.presenter
    }
}
