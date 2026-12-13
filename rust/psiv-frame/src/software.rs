//! The software rasterizer: the runtime's snapshot drawn into a [`Frame`]
//! from the pack's indexed art, without an engine.
//!
//! This first slice draws the dialogue window ([`crate::dialogue`]) and
//! nothing else. Every pixel it draws is a palette index of art baked in the
//! window line ([`crate::window::WindowLine`]), drawn as the live CRAM word at
//! that index ([`psiv_data::color::cram_rgb`]): the VDP's own rule, which
//! Godot's window shader reaches by matching the baked colours. With no
//! window line known (a pack without `Pal_Init_Line_3`), the art's own
//! colours draw, as the shell draws them while no live palette is known.
//!
//! What the slice cannot draw it refuses ([`Unsupported`]) or leaves
//! uncovered ([`Frame::covered`]); it never draws a guess.

use std::collections::BTreeMap;
use std::fmt;

use psiv_data::color::cram_rgb;
use psiv_data::{DialogueSet, GameData, PackOverlay};
use psiv_runtime::{DialogueView, Session};

use crate::dialogue::{Art, CHOICE_CURSOR_PATTERN, DialogueLayout, MENU_FONT_PNG};
use crate::frame::Frame;
use crate::indexed::Indexed;
use crate::window::{
    WINDOW_LINE, WINDOW_LINE_ROM, WindowLine, pack_window_atlas, role_specs, strip_cell,
};

/// Art the rasterizer cannot draw, or a pack it cannot load.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtError(pub String);

impl fmt::Display for ArtError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ArtError {}

/// What the session shows that this slice does not draw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unsupported {
    /// A session mode with screens of its own: the title, a battle, a shop,
    /// the camp, the job board, the destination or world map, the flight or
    /// the game over.
    Mode(&'static str),
    /// A presentation over the field this slice does not draw: a battle's
    /// entry band or screen, or a panel cutscene's planes.
    Overlay(&'static str),
    /// The window asks for art the slice does not hold or draw: a glyph or
    /// portrait the pack lacks, the YES/NO window, or art drawn on the window
    /// line with an opaque colour 0. Or a map picture that will not decode,
    /// is not indexed, or draws a colour off the field's two lines.
    Art(String),
    /// A map effect or camera state the map layer does not draw: patch
    /// tiles, a layout variant, an art-cycle frame, conveyor belts, line
    /// scroll, planes scrolled apart or a wrapping map, or a map update or
    /// effect entry the runtime itself reports it cannot apply.
    Effect(String),
    /// A field object the field layer cannot place ([`crate::field`]): a
    /// vehicle, a beam or eclipse-torch object, or an object a scene
    /// rewrote.
    Sprite(String),
}

impl fmt::Display for Unsupported {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Unsupported::Mode(mode) => write!(f, "the software frame does not draw the {mode}"),
            Unsupported::Overlay(what) => write!(f, "the software frame does not draw {what}"),
            Unsupported::Art(what) => write!(f, "the software frame cannot draw {what}"),
            Unsupported::Effect(what) => write!(f, "the map layer does not draw {what}"),
            Unsupported::Sprite(what) => write!(f, "the field layer does not place {what}"),
        }
    }
}

impl std::error::Error for Unsupported {}

/// The dialogue window's art, decoded once.
#[derive(Debug, Clone, PartialEq, Eq)]
struct DialogueArt {
    /// The nine roles packed pre-flipped, and each role's cut of it.
    roles: Indexed,
    regions: [(i32, i32, i32, i32); 9],
    font: Indexed,
    arrow: Indexed,
    portraits: BTreeMap<u8, Indexed>,
    /// `None` when the pack has no YES/NO window.
    choice: Option<(Indexed, Indexed)>,
}

impl DialogueArt {
    fn load(
        pack: &PackOverlay,
        set: &DialogueSet,
        layout: &DialogueLayout,
    ) -> Result<Self, ArtError> {
        let strip = Indexed::read(pack, &set.window.png)?;
        let specs =
            role_specs(set).ok_or_else(|| ArtError("window roles are incomplete".into()))?;
        // The atlas packer moves four-byte pixels: index, opacity and two
        // spare bytes.
        let pixels: Vec<u8> = strip
            .index
            .iter()
            .zip(&strip.opaque)
            .flat_map(|(&index, &opaque)| [index, u8::from(opaque), 0, 0])
            .collect();
        let dimension = |value: usize| {
            u32::try_from(value).map_err(|_| ArtError(format!("{} is too large", set.window.png)))
        };
        let atlas = pack_window_atlas(
            &pixels,
            dimension(strip.width)?,
            dimension(strip.height)?,
            &specs,
        )
        .ok_or_else(|| ArtError(format!("a window role leaves {}", set.window.png)))?;
        let roles = Indexed {
            width: atlas.width as usize,
            height: atlas.height as usize,
            index: atlas
                .pixels
                .as_chunks::<4>()
                .0
                .iter()
                .map(|pixel| pixel[0])
                .collect(),
            opaque: atlas
                .pixels
                .as_chunks::<4>()
                .0
                .iter()
                .map(|pixel| pixel[1] != 0)
                .collect(),
            palette: strip.palette.clone(),
        };
        let regions = atlas
            .regions
            .map(|(x, y, w, h)| (x as i32, y as i32, w as i32, h as i32));
        let mut portraits = BTreeMap::new();
        for portrait in &set.portraits.portraits {
            portraits.insert(portrait.id, Indexed::read(pack, &portrait.png)?);
        }
        let choice = if layout.has_choice() {
            let cursor = strip_cell(CHOICE_CURSOR_PATTERN)
                .and_then(|cell| strip.cut(cell))
                .ok_or_else(|| ArtError("the YES/NO cursor leaves the window strip".into()))?;
            Some((Indexed::read(pack, MENU_FONT_PNG)?, cursor))
        } else {
            None
        };
        Ok(DialogueArt {
            roles,
            regions,
            font: Indexed::read(pack, &set.font.png)?,
            arrow: Indexed::read(pack, &set.trees.window.scroll_arrow.png)?,
            portraits,
            choice,
        })
    }

    /// Every picture, for the palette check.
    fn pictures(&self) -> impl Iterator<Item = &Indexed> {
        [&self.roles, &self.font, &self.arrow]
            .into_iter()
            .chain(self.portraits.values())
            .chain(self.choice.iter().flat_map(|(font, cursor)| [font, cursor]))
    }
}

/// The software renderer for one pack: the layouts and decoded art of the
/// layers this slice draws.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Renderer {
    layout: DialogueLayout,
    art: DialogueArt,
    /// `Pal_Init_Line_3`, the words the window art is baked in, when the pack
    /// carries them.
    baked: Option<[u16; 16]>,
}

impl Renderer {
    /// Loads `data`'s dialogue art through `pack`.
    ///
    /// # Errors
    ///
    /// No dialogue set, art that will not decode or is not indexed, or art
    /// whose palette is not the window line's.
    pub fn load(data: &GameData, pack: &PackOverlay) -> Result<Renderer, ArtError> {
        let set = data
            .dialogue()
            .ok_or_else(|| ArtError("the pack has no dialogue set".into()))?;
        let layout = DialogueLayout::new(&set).map_err(|error| ArtError(error.0))?;
        let art = DialogueArt::load(pack, &set, &layout)?;
        let baked = data
            .scene_palettes()
            .words(WINDOW_LINE_ROM)
            .and_then(|words| <[u16; 16]>::try_from(words.get(..16)?).ok());
        if let Some(baked) = baked {
            let colours = baked.map(cram_rgb);
            for picture in art.pictures() {
                if picture.palette.get(..16) != Some(&colours[..]) {
                    return Err(ArtError(
                        "dialogue art is not baked in the window line's colours".into(),
                    ));
                }
            }
        }
        Ok(Renderer { layout, art, baked })
    }

    /// The frame `session` shows, as far as this slice draws it: the
    /// dialogue window over pixels it leaves uncovered.
    ///
    /// # Errors
    ///
    /// The session shows something this slice does not draw.
    pub fn render(&self, session: &Session) -> Result<Frame, Unsupported> {
        refuse_unsupported(session, false)?;
        let runtime = session.runtime();
        let mut frame = Frame::new();
        if let Some(view) = runtime.dialogue_view() {
            let cram = runtime.cram();
            let line = self.baked.and_then(|baked| {
                WindowLine::new(WINDOW_LINE, &cram.words, cram.live, &baked, None)
            });
            self.draw_dialogue(&mut frame, &view, line.as_ref())?;
        }
        Ok(frame)
    }

    fn draw_dialogue(
        &self,
        frame: &mut Frame,
        view: &DialogueView,
        line: Option<&WindowLine>,
    ) -> Result<(), Unsupported> {
        let list = self.layout.draw_list(view);
        if !list.missing_glyphs.is_empty() {
            return Err(Unsupported::Art(format!(
                "{} characters with no glyph",
                list.missing_glyphs.len()
            )));
        }
        let (ox, oy) = self.layout.origin();
        for blit in &list.blits {
            let (picture, (sx, sy)) = match blit.art {
                Art::Window(role) => {
                    let (x, y, _, _) = self.art.regions[role as usize];
                    (&self.art.roles, (x, y))
                }
                Art::Font => (&self.art.font, (0, 0)),
                Art::ScrollArrow => (&self.art.arrow, (0, 0)),
                Art::Portrait(id) => (
                    self.art
                        .portraits
                        .get(&id)
                        .ok_or_else(|| Unsupported::Art(format!("portrait {id}")))?,
                    (0, 0),
                ),
                Art::MenuFont | Art::ChoiceCursor => {
                    let (font, cursor) = self
                        .art
                        .choice
                        .as_ref()
                        .ok_or_else(|| Unsupported::Art("the YES/NO window".into()))?;
                    let picture = if blit.art == Art::MenuFont {
                        font
                    } else {
                        cursor
                    };
                    (picture, (0, 0))
                }
            };
            let src = blit.src;
            for dy in 0..src.height {
                for dx in 0..src.width {
                    let (px, py) = (sx + src.x + dx, sy + src.y + dy);
                    let at = usize::try_from(px)
                        .ok()
                        .zip(usize::try_from(py).ok())
                        .filter(|&(px, py)| px < picture.width && py < picture.height)
                        .map(|(px, py)| py * picture.width + px)
                        .ok_or_else(|| {
                            Unsupported::Art(format!("a blit outside {:?}", blit.art))
                        })?;
                    if !picture.opaque[at] {
                        continue;
                    }
                    let index = usize::from(picture.index[at]);
                    let colour = match line {
                        // A pattern shows colours 1-15 of its line; colour 0
                        // is the transparent one.
                        Some(line) if (1..16).contains(&index) => cram_rgb(line.live[index]),
                        Some(_) => {
                            return Err(Unsupported::Art(format!(
                                "{:?} opaque colour {index} on the window line",
                                blit.art
                            )));
                        }
                        None => picture.palette[index],
                    };
                    frame.put(ox + blit.x + dx, oy + blit.y + dy, colour);
                }
            }
        }
        Ok(())
    }
}

/// Refuses a session whose screen this slice does not draw. With
/// `camp_allowed`, the camp passes: its windows sit over the field's planes,
/// which stay up under them (the map layer, [`crate::map`]).
pub(crate) fn refuse_unsupported(session: &Session, camp_allowed: bool) -> Result<(), Unsupported> {
    let runtime = session.runtime();
    let modes = [
        (session.title().is_some(), "title"),
        (session.game_over_active(), "game over"),
        (session.battle_active(), "battle"),
        (session.shop_view().is_some(), "shop"),
        (session.camp_view().is_some() && !camp_allowed, "camp"),
        (session.job_board_view().is_some(), "job board"),
        (session.destination_view().is_some(), "destination menu"),
        (session.world_map_view().is_some(), "world map"),
        (session.flight_view().is_some(), "flight"),
    ];
    if let Some((_, mode)) = modes.into_iter().find(|(active, _)| *active) {
        return Err(Unsupported::Mode(mode));
    }
    let overlays = [
        (
            runtime.event_battle_entry_band().is_some(),
            "a battle's entry band",
        ),
        (
            runtime.battle_entry_screen().is_some(),
            "a battle's entry screen",
        ),
        (
            runtime
                .scene_event()
                .is_some_and(|event| event.0 & 0x8000 != 0),
            "a panel cutscene",
        ),
    ];
    if let Some((_, overlay)) = overlays.into_iter().find(|(active, _)| *active) {
        return Err(Unsupported::Overlay(overlay));
    }
    Ok(())
}
