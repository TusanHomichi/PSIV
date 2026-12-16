//! Unified engine-free presentation observer and tick state shared by
//! `psiv-godot` and portable software callers (#886).
//!
//! [`PresentationState`] owns the per-tick observed state across title, field,
//! cutscenes, menus, battle loading, active battles and game-over fades:
//! [`crate::animation::FieldAnimation`] (including [`crate::display::FieldDisplay`]
//! and [`crate::field::FieldSpriteOrder`]), [`crate::scene::SceneVisuals`],
//! [`crate::scene::planes::PanelStack`], [`crate::scene::planes::PicturePlane`],
//! opening visibility, [`crate::scene::window::SceneWindow`],
//! [`crate::scene::planes::RedFlash`], [`crate::text_plane::TextPlane`],
//! flight caption, cinema letterbox state, [`crate::palette::CramState`] and
//! [`crate::battle::stage::Stage`].
//!
//! Observation happens once per unpaused tick through
//! [`PresentationState::begin_tick`] (returning a linear [`TickToken`]) and
//! [`PresentationState::observe_frame`] (consuming both the token and the
//! [`psiv_runtime::Frame`] by value), or [`PresentationState::step`] for
//! headless callers. All drawing and inspection borrow `&PresentationState`
//! immutably, so repeated or skipped draws never advance clocks or mutate
//! staged/visible state.

mod events;
mod music;
mod observe;
mod state;

pub use music::{AudioAction, MusicRestore};
pub use state::{
    CameraTarget, HostAudio, HostEffects, PresentationState, SABOTAGE_ALARM_RED_FRAMES, TickToken,
    ZIO_EYES_RED_FRAMES,
};

#[cfg(test)]
mod tests;
