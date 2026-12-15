//! Unified retail `z = 1000` window plane (`WindowPlane`).
//!
//! Composes all six screen-space field window families onto one reusable
//! 320×224 straight-alpha RGBA8 [`Surface`] in `Field::ready()` creation order:
//!
//! 1. `Dialogue` / `Choice` (`DialoguePlane`, CRAM line 2 `$C000`)
//! 2. `Shop` (`CampChrome::shop`, CRAM line 2 `$C000`)
//! 3. `Destination` (planetary map on lines 0–1 + `CampChrome::destination`
//!    windows / `FieldRoutine_PlaceName` arrival label on CRAM line 2 `$C000`)
//! 4. `WorldMap` (`overview::world_map` + `CampChrome::world_label` on CRAM
//!    line 2 `$C000`)
//! 5. `JobBoard` (`CampChrome::guild_board`: `Window` on CRAM line 2 `$C000`,
//!    `Done` on CRAM line 1 `$A000`, `Closed` on CRAM line 3 `$E000`)
//! 6. `Camp` (`CampMenu::draw_list`, CRAM line 2 `$C000`)
//!
//! Every window family's art is baked in CRAM line 2's `Pal_Init_Line_3`
//! colours (`$296300`). [`recolor_surface`] maps opaque and translucent pixels
//! through [`WindowLine::recolor`] (indices `1..16`, preserving alpha and
//! mapping baked black to `live[1]`, which also keeps YES/NO choice labels on
//! lit CRAM). The strict software compositor (`crate::software::overlays`)
//! reuses [`recolor_surface`] and [`rasterize_recolored_quads`] while keeping
//! its own strict coverage and translucency refusals untouched.

use std::collections::BTreeMap;
use std::sync::Arc;

use psiv_data::{CharactersFile, DialogueSet, GuildBoard, PackOverlay};
use psiv_runtime::{
    CampView, DestinationView, DialogueView, JobBoardView, Session, ShopView, WorldMapView,
};

use crate::camp::{
    BoardQuads, CampChrome, CampMenu, DestinationPicture, DestinationState, job_board_visible,
};
use crate::dialogue::{DialoguePlane, MENU_FONT_PNG};
use crate::palette::CramState;
use crate::presenter::PresentationState;
use crate::scene::planes::PlaneStatus;
use crate::software::Unsupported;
use crate::surface::{Sheet, Surface, over};
use crate::window::{
    GUILD_CLOSED_LINE, GUILD_DONE_LINE, Quad, WINDOW_LINE, WINDOW_LINE_ROM, WindowLine, rasterize,
    unlit_line,
};
use crate::{HEIGHT, WIDTH};

/// CRAM lines that retail window art draws on: `$A000` (1), `$C000` (2), and
/// `$E000` (3).
pub const WINDOW_LINES: [usize; 3] = [GUILD_DONE_LINE, WINDOW_LINE, GUILD_CLOSED_LINE];

/// True when `line` is one of the CRAM lines retail window art binds to.
#[must_use]
pub const fn is_window_line(line: usize) -> bool {
    matches!(line, GUILD_DONE_LINE | WINDOW_LINE | GUILD_CLOSED_LINE)
}

/// A retail window family whose art is baked in `Pal_Init_Line_3` (CRAM line 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowFamily {
    /// The message box: frame, glyphs, portrait and scroll arrow.
    Dialogue,
    /// The YES/NO prompt shares the message box draw list.
    Choice,
    /// The field camp and chest windows, their text and STATUS portraits.
    Camp,
    /// The shop and inn windows, their text and the shopkeeper's portrait.
    Shop,
    /// The Hunter's Guild list window: frame, cursors and open rows on line 2,
    /// collected rows on line 1 (`$A000`), and closed/pending rows on line 3
    /// (`$E000`).
    JobBoard,
    /// The ship's destination windows and post-reload arrival place name
    /// (excluding the planetary map under them, which renders from lines 0–1).
    Destination,
    /// The overworld planet map's label box (excluding the overview map under it).
    WorldMap,
}

/// One window-art layer bound to a single CRAM palette line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowLayer {
    /// Dialogue message box and YES/NO prompt (`$C000`).
    Dialogue,
    /// Camp and chest windows (`$C000`).
    Camp,
    /// Shop and inn windows (`$C000`).
    Shop,
    /// Hunter's Guild frame, cursors and open jobs (`$C000`).
    JobBoard,
    /// Hunter's Guild collected jobs (`$A000`).
    JobDone,
    /// Hunter's Guild closed/pending jobs (`$E000`).
    JobClosed,
    /// Destination prompt/list and arrival place-name windows (`$C000`).
    Destination,
    /// World map planet label box (`$C000`).
    WorldMap,
}

impl WindowFamily {
    /// Every window family drawn from live CRAM on the window plane.
    pub const ALL: [Self; 7] = [
        Self::Dialogue,
        Self::Choice,
        Self::Camp,
        Self::Shop,
        Self::JobBoard,
        Self::Destination,
        Self::WorldMap,
    ];

    /// The palette-bound layers that draw this family.
    #[must_use]
    pub const fn layers(self) -> &'static [WindowLayer] {
        match self {
            Self::Dialogue | Self::Choice => &[WindowLayer::Dialogue],
            Self::Camp => &[WindowLayer::Camp],
            Self::Shop => &[WindowLayer::Shop],
            Self::JobBoard => &[
                WindowLayer::JobBoard,
                WindowLayer::JobDone,
                WindowLayer::JobClosed,
            ],
            Self::Destination => &[WindowLayer::Destination],
            Self::WorldMap => &[WindowLayer::WorldMap],
        }
    }
}

impl WindowLayer {
    /// The CRAM line this layer's art indices draw on (`$C000` = 2, `$A000` = 1,
    /// `$E000` = 3).
    #[must_use]
    pub const fn line(self) -> usize {
        match self {
            Self::JobDone => GUILD_DONE_LINE,
            Self::JobClosed => GUILD_CLOSED_LINE,
            Self::Dialogue
            | Self::Camp
            | Self::Shop
            | Self::JobBoard
            | Self::Destination
            | Self::WorldMap => WINDOW_LINE,
        }
    }
}

/// Keep the draw order and the actual glyph-to-line bindings identical in
/// the live window plane and in strict field comparisons.
pub(crate) fn guild_layers(quads: &BoardQuads) -> [(WindowLayer, &[Quad], &'static str); 3] {
    [
        (WindowLayer::JobBoard, &quads.window, "guild board window"),
        (WindowLayer::JobDone, &quads.done, "guild board done rows"),
        (
            WindowLayer::JobClosed,
            &quads.closed,
            "guild board closed rows",
        ),
    ]
}

/// Controlled wrong-binding fault for palette probes (`PSIV_DEBUG_ROUTE=1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowLineFault {
    /// Draw layers bound to `line` in their raw baked colours without CRAM recolouring.
    UnbindLine(usize),
    /// Draw layers bound to `from` using CRAM line `to`'s words instead.
    RebindLine { from: usize, to: usize },
}

/// Per-CRAM-line overrides applied during [`WindowPlane::sync`].
///
/// Shipping gameplay passes `&WindowLineOverrides::default()`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct WindowLineOverrides {
    /// Controlled replacement words per CRAM line (`debug_window_line`).
    pub live: [Option<[u16; 16]>; 4],
    /// Per-CRAM-line visibility masks (`debug_window_hide_line`).
    pub hidden_lines: [bool; 4],
    /// Optional wrong-binding negative control (`debug_window_fault`).
    pub debug_fault: Option<WindowLineFault>,
}

/// Resolved palette action for one CRAM line during window composition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResolvedLine {
    /// Skip drawing window-art layers on this line.
    Hidden,
    /// Draw baked pixels unchanged (absent `Pal_Init_Line_3` or `UnbindLine`).
    Raw,
    /// Recolour baked pixels through `WindowLine`.
    Recolor(WindowLine),
}

impl ResolvedLine {
    const fn window_line(&self) -> Option<&WindowLine> {
        match self {
            Self::Recolor(line) => Some(line),
            Self::Hidden | Self::Raw => None,
        }
    }
}

impl WindowLineOverrides {
    fn resolve(
        &self,
        line: usize,
        cram: &CramState,
        baked: &[u16],
        guild: Option<&GuildBoard>,
    ) -> ResolvedLine {
        if line >= 4 {
            return ResolvedLine::Raw;
        }
        if self.hidden_lines[line] {
            return ResolvedLine::Hidden;
        }
        let effective = match self.debug_fault {
            Some(WindowLineFault::UnbindLine(fault_line)) if fault_line == line => {
                return ResolvedLine::Raw;
            }
            Some(WindowLineFault::RebindLine { from, to }) if from == line && to < 4 => to,
            _ => line,
        };
        let unlit = unlit_line(effective, guild);
        match WindowLine::new(effective, cram.words(), cram.live(), baked, unlit) {
            Some(drawn) => {
                let drawn = self.live[effective].map_or(drawn, |words| drawn.with_live(words));
                ResolvedLine::Recolor(drawn)
            }
            None => ResolvedLine::Raw,
        }
    }
}

/// Non-fatal diagnostics produced while configuring or syncing [`WindowPlane`].
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct WindowPlaneDiagnostics {
    pub warnings: Vec<String>,
    pub errors: Vec<String>,
}

/// Outcome of [`WindowPlane::sync`].
pub struct WindowSyncResult<'a> {
    pub status: PlaneStatus<'a>,
    pub diagnostics: WindowPlaneDiagnostics,
}

/// Recolours every non-transparent pixel of `surface` in place through `line`,
/// matching [`WindowLine::recolor`] (`baked[1..16]` -> `live[1..16]`) while
/// preserving straight alpha for translucent mod art.
pub fn recolor_surface(surface: &mut Surface, line: Option<&WindowLine>) {
    let Some(line) = line else {
        return;
    };
    if line.baked == line.live {
        return;
    }
    let recolor = line.rgb_mapping();
    for [r, g, b, alpha] in surface.pixels_mut() {
        if *alpha != 0 {
            [*r, *g, *b] = recolor([*r, *g, *b]);
        }
    }
}

/// Rasterizes `quads` into a fresh 320×224 [`Surface`] and recolours it through
/// `line`. Shared with the strict software compositor (`crate::software::overlays`).
pub(crate) fn rasterize_recolored_quads(
    quads: &[Quad],
    line: Option<&WindowLine>,
    label: &str,
) -> Result<Surface, Unsupported> {
    let mut plane = Surface::default();
    rasterize(quads, &mut plane).map_err(|(src, dest)| {
        Unsupported::Art(format!("{label} blit {src} at {dest} leaves its sheet"))
    })?;
    recolor_surface(&mut plane, line);
    Ok(plane)
}

fn composite_over(dst: &mut Surface, src: &Surface) {
    for (out, &pixel) in dst
        .pixels_mut()
        .iter_mut()
        .zip(src.rgba().as_chunks::<4>().0)
    {
        over(out, pixel);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DrawnWindowKey {
    dialogue: Option<DialogueView>,
    shop: Option<ShopView>,
    destination_page: Option<(DestinationView, DestinationPicture)>,
    destination_arrival: Option<String>,
    world_map: Option<WorldMapView>,
    job_board: Option<JobBoardView>,
    camp: Option<CampView>,
    lines: [ResolvedLine; 4],
}

impl DrawnWindowKey {
    #[expect(clippy::too_many_arguments, reason = "exact frame key comparison")]
    fn matches(
        &self,
        dialogue: Option<&DialogueView>,
        shop: Option<&ShopView>,
        destination_page: Option<(&DestinationView, DestinationPicture)>,
        destination_arrival: Option<&str>,
        world_map: Option<&WorldMapView>,
        job_board: Option<&JobBoardView>,
        camp: Option<&CampView>,
        lines: &[ResolvedLine; 4],
    ) -> bool {
        self.dialogue.as_ref() == dialogue
            && self.shop.as_ref() == shop
            && self.destination_page.as_ref().map(|(v, p)| (v, *p)) == destination_page
            && self.destination_arrival.as_deref() == destination_arrival
            && self.world_map.as_ref() == world_map
            && self.job_board.as_ref() == job_board
            && self.camp.as_ref() == camp
            && &self.lines == lines
    }
}

/// Reusable 320×224 software window plane shared by live presentation.
///
/// Owns loaded window art, lazy dialogue/shop/world-map/destination caches,
/// dirty-key stationary reuse, and the composed straight-alpha RGBA8 buffer.
/// Never mutates [`Session`] or [`CramState`].
#[derive(Default)]
pub struct WindowPlane {
    dialogue: Option<DialoguePlane>,
    chrome: Option<CampChrome>,
    camp: CampMenu,
    shop_portrait: Option<Arc<Sheet>>,
    shop_portrait_for: Option<usize>,
    destination_picture: Option<(DestinationPicture, Vec<u8>)>,
    world_map_pictures: BTreeMap<String, Sheet>,
    surface: Surface,
    scratch: Surface,
    last_key: Option<DrawnWindowKey>,
}

impl WindowPlane {
    /// Loads dialogue art, shared menu chrome, and camp STATUS portraits using
    /// the caller's `decode` hook (supporting Godot's mod image formats or
    /// pure-Rust PNG decoding in tests). Clears all prior pack and transient caches.
    pub fn configure(
        &mut self,
        set: &DialogueSet,
        pack: &PackOverlay,
        mut decode: impl FnMut(&str) -> Option<Sheet>,
    ) -> WindowPlaneDiagnostics {
        self.invalidate();
        let mut diagnostics = WindowPlaneDiagnostics::default();

        match DialoguePlane::load(set, &mut decode) {
            Ok(art) => self.dialogue = Some(art),
            Err(error) => diagnostics.errors.push(format!("dialogue: {error}")),
        }

        let chrome = decode(&set.window.png)
            .zip(decode(MENU_FONT_PNG))
            .and_then(|(strip, font)| CampChrome::new(&strip, font, set));
        if chrome.is_none() {
            diagnostics
                .errors
                .push("window chrome failed to load".to_owned());
        }
        self.chrome = chrome;

        let mut camp = CampMenu::default();
        if let Ok(characters) = pack.read_json_data::<CharactersFile>("battle/characters.json") {
            for character in characters.characters {
                let Some(portrait) = character.status_portrait else {
                    continue;
                };
                if let Some(image) = decode(&portrait.png) {
                    camp.set_portrait(character.character_id, image);
                } else {
                    diagnostics.warnings.push(format!(
                        "camp status portrait failed to load: {}",
                        portrait.png
                    ));
                }
            }
        } else {
            diagnostics
                .warnings
                .push("camp STATUS character data failed to load".to_owned());
        }
        self.camp = camp;

        diagnostics
    }

    /// Drops every pack-derived and transient cache and clears the output buffer
    /// (for hot-reload or full teardown).
    pub fn invalidate(&mut self) {
        self.dialogue = None;
        self.chrome = None;
        self.camp = CampMenu::default();
        self.world_map_pictures.clear();
        self.clear_transient();
    }

    /// Drops per-modal transient caches and clears the composed frame while
    /// keeping loaded pack art warm (for title return or mode teardown).
    pub fn clear_transient(&mut self) {
        self.shop_portrait = None;
        self.shop_portrait_for = None;
        self.destination_picture = None;
        // Only a successful draw leaves pixels in the output. Avoid clearing
        // an already empty 320×224 surface on every ordinary field tick.
        if self.last_key.take().is_some() {
            self.surface.clear();
        }
    }

    /// `(cached_portraits, pack_ceiling)` for the lazy dialogue portrait cache.
    #[must_use]
    pub fn portrait_cache(&self) -> (usize, usize) {
        self.dialogue.as_ref().map_or((0, 0), |art| {
            let (sheets, ceiling) = art.portrait_cache();
            (sheets.len(), ceiling)
        })
    }

    /// Most recently composed 320×224 straight-alpha RGBA8 pixels.
    #[must_use]
    pub fn rgba(&self) -> &[u8] {
        self.surface.rgba()
    }

    /// Synchronizes the 320×224 window plane against observed
    /// `&PresentationState` and `&Session`, hiding and clearing transient
    /// caches whenever [`PresentationState::hides_window_plane`] is true
    /// (including battle entry sweeps, static/session battle fixtures, and
    /// defeat holds). Never mutates `state` or `session`.
    pub fn sync_for_state(
        &mut self,
        state: &PresentationState,
        session: &Session,
        overrides: &WindowLineOverrides,
        decode: impl FnMut(&str) -> Option<Sheet>,
    ) -> WindowSyncResult<'_> {
        if state.hides_window_plane(session) {
            self.clear_transient();
            return WindowSyncResult {
                status: PlaneStatus::Hidden,
                diagnostics: WindowPlaneDiagnostics::default(),
            };
        }
        self.sync(session, state.cram(), overrides, decode)
    }

    /// Synchronizes the 320×224 window plane against `&Session` and `&CramState`.
    ///
    /// Skips redraw when every active view and resolved CRAM window line match
    /// the last composed frame. Never mutates `session` or `cram`.
    pub fn sync(
        &mut self,
        session: &Session,
        cram: &CramState,
        overrides: &WindowLineOverrides,
        mut decode: impl FnMut(&str) -> Option<Sheet>,
    ) -> WindowSyncResult<'_> {
        let mut diagnostics = WindowPlaneDiagnostics::default();

        if session.title().is_some() || session.game_over_active() || session.battle_active() {
            self.clear_transient();
            return WindowSyncResult {
                status: PlaneStatus::Hidden,
                diagnostics,
            };
        }

        let runtime = session.runtime();
        let dialogue = runtime.dialogue_view();
        let shop = session.shop_view();
        let dest = DestinationState::from_session(session);
        let world_map = session.world_map_view();
        let job_board = session
            .job_board_view()
            .filter(|view| job_board_visible(Some(view)));
        let camp = session.camp_view();

        let families = [
            (WindowFamily::Dialogue, dialogue.is_some()),
            (WindowFamily::Shop, shop.is_some()),
            (WindowFamily::Destination, dest.is_visible()),
            (WindowFamily::WorldMap, world_map.is_some()),
            (WindowFamily::JobBoard, job_board.is_some()),
            (WindowFamily::Camp, camp.is_some()),
        ];
        if !families.iter().any(|&(_, active)| active) {
            self.clear_transient();
            return WindowSyncResult {
                status: PlaneStatus::Hidden,
                diagnostics,
            };
        }

        let data = runtime.data();
        let baked = data.scene_palettes().words(WINDOW_LINE_ROM).unwrap_or(&[]);
        let guild = data.guild();

        // A choice shares its dialogue layer. Unused lines stay out of the
        // draw key, so e.g. a water palette change cannot dirty a held menu.
        let mut lines = [ResolvedLine::Hidden; 4];
        for (family, active) in families {
            if active {
                for layer in family.layers() {
                    let line = layer.line();
                    lines[line] = overrides.resolve(line, cram, baked, guild);
                }
            }
        }
        let visible_line = |layer: WindowLayer| {
            let line = lines[layer.line()];
            (line != ResolvedLine::Hidden).then_some(line)
        };

        if self.last_key.as_ref().is_some_and(|key| {
            key.matches(
                dialogue.as_ref(),
                shop,
                dest.page,
                dest.arrival,
                world_map.as_ref(),
                job_board,
                camp,
                &lines,
            )
        }) {
            return WindowSyncResult {
                status: PlaneStatus::Ready {
                    surface: &self.surface,
                    changed: false,
                },
                diagnostics,
            };
        }

        if shop.is_none() {
            self.shop_portrait = None;
            self.shop_portrait_for = None;
        }
        if dest.page.is_none() {
            self.destination_picture = None;
        }

        self.surface.clear();
        let mut any_drawn = false;

        // 1. Dialogue & YES/NO choice (`$C000`, CRAM line 2).
        if let Some(view) = dialogue.as_ref()
            && let Some(resolved) = visible_line(WindowLayer::Dialogue)
            && let Some(art) = self.dialogue.as_mut()
        {
            if let Some(id) = view.portrait
                && let Err(error) = art.cache_portrait(id, &mut decode)
            {
                diagnostics.errors.push(format!("dialogue: {error}"));
            }
            match art.draw(view) {
                Ok((mut plane, missing)) => {
                    for ch in missing {
                        diagnostics
                            .errors
                            .push(format!("dialogue: no glyph for {ch:?}"));
                    }
                    recolor_surface(&mut plane, resolved.window_line());
                    composite_over(&mut self.surface, &plane);
                    any_drawn = true;
                }
                Err(error) => diagnostics.errors.push(format!("dialogue: {error}")),
            }
        }

        // 2. Shop / Inn (`$C000`, CRAM line 2).
        if let Some(view) = shop
            && let Some(resolved) = visible_line(WindowLayer::Shop)
        {
            if self.shop_portrait_for != Some(view.counter.id) {
                self.shop_portrait = view
                    .counter
                    .portrait_png
                    .as_deref()
                    .and_then(&mut decode)
                    .map(Arc::new);
                self.shop_portrait_for = Some(view.counter.id);
            }
            if let Some(chrome) = self.chrome.as_ref() {
                let quads = chrome.shop(view, self.shop_portrait.as_ref());
                if draw_quads_onto(
                    &mut self.surface,
                    &mut self.scratch,
                    &quads,
                    resolved.window_line(),
                    &mut diagnostics,
                ) {
                    any_drawn = true;
                }
            }
        }

        // 3. Ship Destination screen (lines 0–1 planetary map + line 2 windows/arrival).
        if dest.is_visible() {
            if let Some((_, picture)) = dest.page {
                if self.destination_picture.as_ref().map(|(key, _)| *key) != Some(picture) {
                    self.destination_picture = data.ship_menu().and_then(|menu| {
                        let pixels = picture.rgba(menu);
                        if pixels.is_none() {
                            diagnostics.errors.push(format!(
                                "destination menu: no background for cover set {}",
                                picture.covers()
                            ));
                        }
                        pixels.map(|pixels| (picture, pixels))
                    });
                }
                if let Some((_, pixels)) = self.destination_picture.as_ref()
                    && pixels.len() == WIDTH * HEIGHT * 4
                {
                    let (chunks, _) = pixels.as_chunks::<4>();
                    self.surface.pixels_mut().copy_from_slice(chunks);
                    any_drawn = true;
                }
            }
            if let Some(resolved) = visible_line(WindowLayer::Destination)
                && let (Some(chrome), Some(menu)) = (self.chrome.as_ref(), data.ship_menu())
            {
                let quads = chrome.destination(menu, dest.page.map(|(v, _)| v), dest.arrival);
                if draw_quads_onto(
                    &mut self.surface,
                    &mut self.scratch,
                    &quads,
                    resolved.window_line(),
                    &mut diagnostics,
                ) {
                    any_drawn = true;
                }
            }
        }

        // 4. Overworld Planet Map (opaque overview + line 2 planet label).
        if let Some(view) = world_map.as_ref() {
            if !self.world_map_pictures.contains_key(&view.png)
                && let Some(sheet) = decode(&view.png)
            {
                self.world_map_pictures.insert(view.png.clone(), sheet);
            }
            let overview = crate::overview::world_map(view, self.world_map_pictures.get(&view.png));
            let (chunks, _) = overview.rgba().as_chunks::<4>();
            self.surface.pixels_mut().copy_from_slice(chunks);
            any_drawn = true;

            if let Some(resolved) = visible_line(WindowLayer::WorldMap)
                && let Some(chrome) = self.chrome.as_ref()
            {
                let quads = chrome.world_label(view);
                if draw_quads_onto(
                    &mut self.surface,
                    &mut self.scratch,
                    &quads,
                    resolved.window_line(),
                    &mut diagnostics,
                ) {
                    any_drawn = true;
                }
            }
        }

        // 5. Hunter's Guild Board: Window (line 2), Done (line 1), Closed (line 3).
        if let Some(view) = job_board
            && let (Some(chrome), Some(guild)) = (self.chrome.as_ref(), guild)
        {
            let quads = chrome.guild_board(guild, view);
            for row in &quads.missing_names {
                diagnostics.errors.push(format!(
                    "guild board row {row} has no job name in guild/guild.json"
                ));
            }
            for (layer, layer_quads, _) in guild_layers(&quads) {
                if let Some(resolved) = visible_line(layer)
                    && draw_quads_onto(
                        &mut self.surface,
                        &mut self.scratch,
                        layer_quads,
                        resolved.window_line(),
                        &mut diagnostics,
                    )
                {
                    any_drawn = true;
                }
            }
        }

        // 6. Camp / Chest Menu (`$C000`, CRAM line 2).
        if let Some(view) = camp
            && let Some(resolved) = visible_line(WindowLayer::Camp)
            && let Some(chrome) = self.chrome.as_ref()
        {
            let quads = self.camp.draw_list(view, chrome);
            if draw_quads_onto(
                &mut self.surface,
                &mut self.scratch,
                &quads,
                resolved.window_line(),
                &mut diagnostics,
            ) {
                any_drawn = true;
            }
        }

        if !any_drawn {
            self.last_key = None;
            return WindowSyncResult {
                status: PlaneStatus::Hidden,
                diagnostics,
            };
        }

        self.last_key = Some(DrawnWindowKey {
            dialogue,
            shop: shop.cloned(),
            destination_page: dest.page.map(|(v, p)| (v.clone(), p)),
            destination_arrival: dest.arrival.map(str::to_owned),
            world_map,
            job_board: job_board.cloned(),
            camp: camp.cloned(),
            lines,
        });

        WindowSyncResult {
            status: PlaneStatus::Ready {
                surface: &self.surface,
                changed: true,
            },
            diagnostics,
        }
    }
}

fn draw_quads_onto(
    dst: &mut Surface,
    scratch: &mut Surface,
    quads: &[Quad],
    line: Option<&WindowLine>,
    diagnostics: &mut WindowPlaneDiagnostics,
) -> bool {
    if quads.is_empty() {
        return false;
    }
    scratch.clear();
    if let Err((src, dest)) = rasterize(quads, scratch) {
        diagnostics
            .errors
            .push(format!("menu: cannot draw {src} at {dest}"));
        return false;
    }
    recolor_surface(scratch, line);
    composite_over(dst, scratch);
    true
}
