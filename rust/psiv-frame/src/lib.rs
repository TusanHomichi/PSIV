//! The engine-free renderer: the runtime's snapshots turned into the retail
//! 320x224 frame in software, so presentation is checked under `cargo test`
//! against the oracle's frames, without Godot or a display (#886).
//!
//! The extraction is staged. What this crate owns is shared with the Godot
//! shell, which draws the same lists with its own textures:
//!
//! - [`window`]: the window strip's nine roles, their flips, the cell order and
//!   the palette line window art draws with;
//! - [`dialogue`]: the message box as a draw list (frame, glyphs, portrait,
//!   YES/NO window, scroll arrow);
//! - [`software`]: the rasterizer, which draws the dialogue window and refuses
//!   the screens and overlays it does not draw yet.
//!
//! The field planes, sprites, priority tiles, scene panels, transitions and
//! the other windows are not drawn here yet: a [`Frame`] leaves their pixels
//! uncovered, and [`Frame::covered`] refuses a comparison that reaches them.
//! The shell's own presentation state (its fades in `transitions.rs`, the
//! cutscene cover and letterbox, the sprite animation clock) is not in the
//! runtime's snapshot at all, so a software frame stands for a native capture
//! only where none of it is active.

pub mod dialogue;
mod frame;
pub mod software;
pub mod window;

pub use frame::{Coverage, Frame, HEIGHT, Rect, WIDTH};
