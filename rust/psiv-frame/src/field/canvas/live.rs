//! The simulation selects poses once. A live draw can record the order in
//! which temporary actors appeared, while a camera refresh only reads it.

use super::{
    DebugCampReceiptPin, FieldAnimation, FieldCanvas, FieldRender, FieldSprite, FieldViewport,
    PackOverlay, RenderMode, RenderRequest, SceneVisuals, Session, Unsupported,
};

/// Previously selected poses used for an interactive field draw.
pub enum LiveDraw<'a> {
    /// First display of a simulation step. Remember new temporary actor slots.
    Step(&'a mut FieldAnimation),
    /// Repaint the same step for a different camera or viewport.
    Refresh(&'a FieldAnimation),
}

pub(super) enum History<'a> {
    Sampled(Option<&'a FieldAnimation>),
    Live(LiveDraw<'a>),
}

impl History<'_> {
    pub(super) fn animation(&self) -> Option<&FieldAnimation> {
        match self {
            Self::Sampled(history) => *history,
            Self::Live(LiveDraw::Step(animation)) => Some(animation),
            Self::Live(LiveDraw::Refresh(animation)) => Some(animation),
        }
    }

    /// Cache hits can come from another observer with the same final order.
    /// Record slot allocation only after a successful draw, including hits.
    pub(super) fn completed(self, sprites: &[FieldSprite]) {
        if let Self::Live(LiveDraw::Step(animation)) = self {
            for sprite in sprites {
                if let Some(slot) = sprite.object.temporary_slot() {
                    animation.observe_temporary_node(slot);
                }
            }
        }
    }
}

impl FieldCanvas {
    /// Display an already sampled step without selecting poses again. A new
    /// temporary slot participates in ordering on the first frame it appears.
    ///
    /// The caller supplies the session and animation separately, so these
    /// draws provide RGBA pixels only. Use [`Self::render_presentation`] with
    /// an observed sample to verify coverage.
    ///
    /// # Errors
    ///
    /// Returns the same presentation errors as [`Self::render_presentation`].
    /// On error the image is cleared and no new slots are recorded.
    pub fn present_live(
        &mut self,
        session: &Session,
        draw: LiveDraw<'_>,
        scene: &SceneVisuals,
        pack: &PackOverlay,
        viewport: FieldViewport,
        debug_camp_receipt: Option<DebugCampReceiptPin>,
    ) -> Result<FieldRender, Unsupported> {
        self.render_guarded(RenderRequest {
            session,
            pack,
            history: History::Live(draw),
            debug_camp_receipt,
            scene_visuals: Some(scene),
            viewport,
            mode: RenderMode::Presentation,
        })
    }
}
