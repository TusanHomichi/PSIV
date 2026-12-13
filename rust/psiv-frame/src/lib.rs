//! The engine-free renderer: the runtime's snapshots turned into the retail
//! 320x224 frame in software, so presentation is checked under `cargo test`
//! against the oracle's frames, without Godot or a display (#886).
//!
//! The extraction is staged. What this crate owns is shared with the Godot
//! shell, which supplies the textures:
//!
//! - [`battle`]: the battle plane, its windows, status strip, cursor and
//!   mounted panel as an ordered list of blits for the shell;
//! - [`menu_font`]: glyph positions shared by the retail menus;
//! - [`credits`]: the ending credits planes composited into an RGBA8 buffer
//!   for the shell to upload, separate from [`software`];
//! - [`window`]: the window strip's nine roles, their flips, the cell order and
//!   the palette line window art draws with;
//! - [`text_plane`]: opening and staff text, glyph placement and crawl fades;
//! - [`dialogue`]: the message box as a draw list (frame, glyphs, portrait,
//!   YES/NO window, scroll arrow);
//! - [`title`]: the title art, menus, replay keyframes and fade levels,
//! - [`software`]: the rasterizer for complete title frames and dialogue,
//!   with explicit coverage for the parts it can draw,
//! - [`scene`]: temporary actors, scene visibility, art and dialogue selection;
//! - [`map`]: the field map layer, the map's pictures at the camera through
//!   the field's CRAM lines, with the picture and palette rules the shell's
//!   map shader uses;
//! - [`transitions`]: cover timing, quantized levels and geometry;
//! - [`animation`]: the field clock, sequence starts and NPC turns observed
//!   between draws;
//! - [`sprites`]: which field object the shell draws, with which sheet,
//!   sequence, frame and screen position;
//! - [`field`]: the field layer, the map's base picture, the field sprites
//!   whose frame the session or its observed history determines, then the
//!   priority overlay.
//!
//! Scene panels, transitions and the other windows are not drawn here yet,
//! nor are sprites in a [`Frame`]: it leaves their pixels uncovered, and
//! [`Frame::covered`] refuses a comparison that reaches them. The map and
//! field layers are [`Layer`]s, not part of the frame: anything not drawn may
//! sit above them, so their coverage is the layer's alone, and a check
//! compares them only where the oracle's own state shows nothing else there.
//! The shell's own presentation state (its active [`transitions`], the
//! cutscene cover and letterbox) is absent from the runtime snapshot. A
//! software frame stands for a native capture only where none of it is active.

pub mod animation;
pub mod battle;
pub mod camp;
pub mod credits;
pub mod dialogue;
pub mod field;
mod frame;
mod indexed;
pub mod map;
pub mod menu_font;
pub mod overview;
pub mod scene;
pub mod software;
pub mod sprites;
pub mod surface;
pub mod text_plane;
pub mod title;
pub mod transitions;
pub mod window;

pub use frame::{Coverage, Frame, HEIGHT, Layer, Rect, WIDTH};
