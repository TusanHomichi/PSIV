//! Clock-free live field draws from previously observed poses.
//!
//! Poses, rewritten-NPC start ticks and dynamic temporary-node tie-order slots
//! are observed once per simulation step before any draw. Live draws borrow
//! [`FieldAnimation`] and [`SceneVisuals`] read-only and never advance clocks
//! or mutate observed state.

use super::{
    DebugCampReceiptPin, FieldAnimation, FieldCanvas, FieldRender, FieldViewport, PackOverlay,
    RenderMode, RenderRequest, SceneVisuals, Session, Unsupported,
};

pub(super) enum History<'a> {
    Sampled(Option<&'a FieldAnimation>),
    Unbound(&'a FieldAnimation),
}

impl History<'_> {
    pub(super) fn animation(&self) -> Option<&FieldAnimation> {
        match self {
            Self::Sampled(history) => *history,
            Self::Unbound(animation) => Some(animation),
        }
    }
}

impl FieldCanvas {
    /// Display an already sampled step without selecting poses or mutating
    /// animation/tie-order history.
    ///
    /// The caller supplies the session and animation separately, so these
    /// draws provide RGBA pixels only and never certify strict coverage. Use
    /// [`Self::render_presentation`] with an observation-bound
    /// [`crate::animation::AnimatedField`] to verify coverage.
    ///
    /// # Errors
    ///
    /// Returns the same presentation errors as [`Self::render_presentation`].
    /// On error the image is cleared.
    pub fn present_live(
        &mut self,
        session: &Session,
        animation: &FieldAnimation,
        scene: &SceneVisuals,
        pack: &PackOverlay,
        viewport: FieldViewport,
        debug_camp_receipt: Option<DebugCampReceiptPin>,
    ) -> Result<FieldRender, Unsupported> {
        self.render_guarded(RenderRequest {
            session,
            pack,
            history: History::Unbound(animation),
            debug_camp_receipt,
            scene_visuals: Some(scene),
            viewport,
            mode: RenderMode::Presentation,
            gate: crate::software::FieldLayerGate::Standard,
        })
    }
}
