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
//! - [`window_plane`]: unified 320×224 `z = 1000` retail window plane
//!   composing Dialogue/Choice, Shop, Destination, WorldMap, JobBoard and Camp
//!   with shared CRAM line recolouring;
//! - [`stage_plane`]: unified 320×224 `z = 550` retail stage plane (Title,
//!   Battle, and Cutscene+Text) plus lazy `z = 1` plane-A picture plane,
//!   sharing scene/text/credits caches and composition order with [`software`];
//! - [`text_plane`]: opening and staff text, glyph placement, crawl fades,
//!   redraw state and reusable software rasterizer;
//! - [`dialogue`]: the message box as a draw list (frame, glyphs, portrait,
//!   YES/NO window, scroll arrow);
//! - [`title`]: the title art, menus, replay keyframes and fade levels,
//! - [`software`]: the rasterizer for the title, observed field, observed
//!   battle and dialogue, with explicit coverage for the parts it can draw,
//! - [`palette`]: shared CRAM line history and indexed RGBA8 recolouring;
//! - [`presenter`]: single per-tick [`presenter::PresentationState`] observer
//!   consuming [`psiv_runtime::Session::frame`] once with linear
//!   [`presenter::TickToken`] enforcement and clock-free read-only draw borrows;
//! - [`scene`]: temporary actors, scene visibility, art, dialogue selection,
//!   generic scene window and reusable scene panel/picture/opening planes;
//! - [`map`]: the field map layer, the map's pictures at the camera through
//!   the field's CRAM lines, with the picture and palette rules the shell's
//!   map shader uses;
//! - [`transitions`] and [`display`]: timing, order, colours and cover geometry,
//! - [`animation`]: the field clock, sequence starts and NPC turns observed
//!   between draws;
//! - [`sprites`]: which field object the shell draws, with which sheet,
//!   sequence, frame and screen position;
//! - [`viewport`] plans field framing, camera interpolation and canvas coverage.
//! - [`field`]: the field layer, the map's base picture, the field sprites
//!   whose frame the session or its observed history determines, then the
//!   priority overlay;
//! - [`harness`]: pure debug selector snapshots, command-line launch arguments,
//!   capture-schedule parsing, shared launch/fixture boot precedence, post-boot
//!   capture/stepper orchestration, tape boundary observation/sequencing, and
//!   scheduled state dump formatting.
//!
//! [`software::Renderer::compose_frame`] composes one complete retail 320×224
//! [`Frame`] through an immutable observed [`presenter::PresentationState`] and
//! reusable [`software::RenderCaches`] across title, battle, observed field,
//! active scenes, plane-A pictures, scene panels, opening stage, ending
//! credits, [`text_plane`], generic scene window, covers, field overlays,
//! `display_off` and `CoverPlane::AboveWindows`. [`software::Renderer::render_field`]
//! draws an observed field, its covers, dialogue, camp menu, shop/inn,
//! Hunter's Guild board, ship destination screen (including post-reload landing
//! place names) and overworld planet map. [`software::Renderer::render_battle`]
//! draws an observed battle, entry load or defeat hold through its owned
//! [`battle::stage::Stage`] and [`display::FieldDisplay`]. A [`Frame`] reports
//! final pixels only where all visible planes are known. Check
//! [`Frame::covered`] before comparing. A [`Layer`] only reports its own
//! pixels. The layer comparisons require independent evidence that no other
//! plane obscures the chosen area.

#![forbid(unsafe_code)]

pub mod animation;
pub mod battle;
pub mod camp;
pub mod credits;
pub mod dialogue;
pub mod display;
pub mod field;
mod frame;
pub mod harness;
mod indexed;
pub mod map;
pub mod menu_font;
pub mod overview;
pub mod palette;
pub mod presenter;
pub mod scene;
pub mod software;
pub mod sprites;
pub mod stage_plane;
pub mod surface;
pub mod text_plane;
pub mod title;
pub mod transitions;
pub mod viewport;
pub mod window;
pub mod window_plane;

#[cfg(test)]
#[path = "../tests/support/png.rs"]
mod png_support;

pub use frame::{Coverage, Frame, HEIGHT, Layer, Rect, WIDTH};
