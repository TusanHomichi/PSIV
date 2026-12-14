//! The destination and guild windows, and the label over the world map.
//! Each palette layer has its own output so a live colour change also
//! reaches the already drawn window. The session owns selection and timing.

use super::{
    CampChrome, Quad,
    layout::{CHILD_CURSOR_PATTERN, SELECTED_CURSOR_PATTERN},
};
use psiv_core::JobColour;
use psiv_data::{GuildBoard, ShipMenu, ShipPalette};
use psiv_runtime::{DestinationPhase, DestinationView, JobBoardView, Session, WorldMapView};

/// The session's active destination screen state, shared between the Godot
/// bridge (`DestinationScreen`) and the software field compositor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DestinationState<'a> {
    /// Active destination menu view and its planetary picture key.
    pub page: Option<(&'a DestinationView, DestinationPicture)>,
    /// Landing place-name label from `FieldRoutine_PlaceName`, if up.
    pub arrival: Option<&'a str>,
}

impl<'a> DestinationState<'a> {
    /// Reads the current destination page and arrival label from `session`.
    #[must_use]
    pub fn from_session(session: &'a Session) -> Self {
        let page = session.destination_view().map(|view| {
            (
                view,
                DestinationPicture::new(view, &session.runtime().cram().words),
            )
        });
        let arrival = session
            .flight_view()
            .and_then(|flight| flight.arrival.as_deref());
        Self { page, arrival }
    }

    /// Whether `DestinationScreen` is visible on this frame.
    #[must_use]
    pub const fn is_visible(self) -> bool {
        self.page.is_some() || self.arrival.is_some()
    }
}

/// Whether `JobBoardScreen` is visible on this frame: hidden before
/// `Window_Draw` uploads its first columns.
#[must_use]
pub fn job_board_visible(view: Option<&JobBoardView>) -> bool {
    view.is_some_and(|view| view.columns > 0)
}

/// The only inputs that change the planetary picture. The arrival
/// label and the list have independent lifetimes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct DestinationPicture {
    covers: usize,
    palette: ShipPalette,
    fading: Option<[u16; 32]>,
}

impl DestinationPicture {
    #[must_use]
    pub fn new(view: &DestinationView, cram: &[u16; psiv_core::palette::PALETTE_WORDS]) -> Self {
        Self {
            covers: view.covers(),
            palette: view.palette(),
            fading: (view.phase == DestinationPhase::Fading)
                .then(|| std::array::from_fn(|i| cram[i])),
        }
    }

    /// The cover set indexes the mounted menu's eight backgrounds.
    #[must_use]
    pub fn covers(self) -> usize {
        self.covers
    }

    /// While fading, the runtime supplies both live CRAM lines.
    #[must_use]
    pub fn rgba(self, menu: &ShipMenu) -> Option<Vec<u8>> {
        match self.fading {
            Some(words) => menu.render_cram(self.covers, &words),
            None => menu.render(self.covers, self.palette),
        }
    }
}

/// The window the prompt (and then the typed message) sits in: `WinGroup_Event`
/// record 5 (`ps4.asm:141166`).
const PROMPT_WINDOW: u8 = 5;
/// The prompt window's text origin, inside its frame (`LoadWindowTiles` at the
/// window's x and y plus one, `ps4.asm:133548-133556`).
const MESSAGE_LINE_ROWS: i32 = 2;

/// `Event_HuntersGuild` loads each row of the same font on one of
/// three CRAM lines. Spaces and separators use the window line.
#[derive(Default)]
pub struct BoardQuads {
    /// $C000, line 2. Open names, window frame and cursors.
    pub window: Vec<Quad>,
    /// $A000, line 1. Collected names.
    pub done: Vec<Quad>,
    /// $E000, line 3. Closed and pending names.
    pub closed: Vec<Quad>,
    /// Skip a missing name while allowing the bridge to report its row.
    pub missing_names: Vec<usize>,
}

impl CampChrome {
    /// `Window_Create` centres a partially opened frame. Rows appear
    /// together once the upload finishes.
    #[must_use]
    pub fn guild_board(&self, guild: &GuildBoard, view: &JobBoardView) -> BoardQuads {
        let mut quads = BoardQuads::default();
        if view.columns == 0 {
            return quads;
        }
        let window = guild.window;
        let (x, y) = (i32::from(window.x), i32::from(window.y));
        let width = i32::from(window.width);
        let columns = i32::from(view.columns);
        self.push_frame_cells(
            &mut quads.window,
            x + (width - columns) / 2,
            y,
            columns,
            i32::from(window.height),
        );
        if columns < width {
            return quads;
        }
        for (row, shown) in view.rows.iter().enumerate() {
            let line = y + 1 + row as i32 * 2;
            let lit =
                view.stamped == Some(row as u8) || (view.cursor_lit && view.cursor == row as u8);
            let pattern = if lit {
                SELECTED_CURSOR_PATTERN
            } else {
                CHILD_CURSOR_PATTERN
            };
            quads
                .window
                .extend(self.window_word(pattern, (x + 1, line)));
            let text = if shown.pending {
                guild.pending.as_str()
            } else if let Some(name) = guild.names.get(row) {
                name.as_str()
            } else {
                quads.missing_names.push(row);
                continue;
            };
            let (glyphs, words) = self.text_parts(text, (x + 3, line));
            quads.window.extend(words);
            match shown.colour {
                JobColour::Open => quads.window.extend(glyphs),
                JobColour::Done => quads.done.extend(glyphs),
                JobColour::Closed => quads.closed.extend(glyphs),
            }
        }
        quads
    }

    /// The prompt, list, cursor boxes and names, in write order.
    /// `WinTiles_CursorBox` adds $67 to $680 for the hollow pattern
    /// (`ps4.asm:340368`). `loc_69A32` stamps $C6E8 over it on confirm
    /// (`ps4.asm:141817`), using the same art as the blinking cursor.
    /// The arrival label can outlive the menu. Fading suppresses both.
    #[must_use]
    pub fn destination(
        &self,
        menu: &ShipMenu,
        view: Option<&DestinationView>,
        arrival: Option<&str>,
    ) -> Vec<Quad> {
        if view.is_some_and(|view| view.phase == DestinationPhase::Fading) {
            return Vec::new();
        }
        if let Some(name) = arrival {
            if let Some(window) = menu.place_window(name.chars().count()) {
                let (x, y) = (i32::from(window.x), i32::from(window.y));
                let mut quads = Vec::new();
                self.push_frame_cells(
                    &mut quads,
                    x,
                    y,
                    i32::from(window.width),
                    i32::from(window.height),
                );
                self.push_text(&mut quads, name, (x + 2, y + 1));
                return quads;
            }
            return Vec::new();
        }
        let Some(view) = view else { return Vec::new() };
        let mut quads = Vec::new();
        if let Some(window) = menu.window(PROMPT_WINDOW)
            && view.prompt_columns > 0
        {
            let (x, y) = (i32::from(window.x), i32::from(window.y));
            self.push_frame_cells(
                &mut quads,
                x + i32::from(window.width.saturating_sub(view.prompt_columns)) / 2,
                y,
                i32::from(view.prompt_columns),
                i32::from(window.height),
            );
            if view.prompt_ready
                && matches!(
                    view.phase,
                    DestinationPhase::Choosing | DestinationPhase::Opening
                )
            {
                self.push_text(&mut quads, menu.prompt(), (x + 1, y + 1));
            } else {
                for (line, text) in view.typed.split('\n').enumerate() {
                    self.push_text(
                        &mut quads,
                        text,
                        (x + 1, y + 1 + line as i32 * MESSAGE_LINE_ROWS),
                    );
                }
            }
        }
        // `Window_Create` with `d0 = rows + 5`: the list window's id.
        let list_id = view.rows.len() as u8 + PROMPT_WINDOW;
        if !view.rows.is_empty()
            && view.list_columns > 0
            && let Some(window) = menu.window(list_id)
        {
            let (x, y) = (i32::from(window.x), i32::from(window.y));
            self.push_frame_cells(
                &mut quads,
                x + i32::from(window.width.saturating_sub(view.list_columns)) / 2,
                y,
                i32::from(view.list_columns),
                i32::from(window.height),
            );
            if view.phase == DestinationPhase::Opening {
                return quads;
            }
            for (row, &world) in view.rows.iter().enumerate() {
                let line = y + 1 + row as i32 * 2;
                // The box is the hollow pattern; the red cursor object (while
                // it is in its visible half) and the stamp a confirm leaves
                // draw the solid one over it.
                let lit = row == view.cursor
                    && match view.phase {
                        DestinationPhase::Opening => false,
                        DestinationPhase::Choosing => view.cursor_visible,
                        DestinationPhase::Confirmed | DestinationPhase::Closing => true,
                        DestinationPhase::Fading => false,
                    };
                let pattern = if lit {
                    SELECTED_CURSOR_PATTERN
                } else {
                    CHILD_CURSOR_PATTERN
                };
                quads.extend(self.window_word(pattern, (x + 1, line)));
                if let Some(name) = menu.name(world) {
                    self.push_text(&mut quads, name, (x + 3, line));
                }
            }
        }
        quads
    }

    /// The overview's planet label remains on the line-2 window layer.
    #[must_use]
    pub fn world_label(&self, view: &WorldMapView) -> Vec<Quad> {
        let cols = (view.name.chars().count() as i32).max(7) + 2;
        let mut out = Vec::new();
        self.push_frame_cells(&mut out, 1, 1, cols, 3);
        self.push_text(&mut out, &view.name, (2, 2));
        out
    }
}
