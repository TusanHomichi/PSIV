//! The software rasterizer: the runtime's snapshot drawn into a [`Frame`]
//! from the pack's indexed art, without an engine.
//!
//! The title fills the screen ([`crate::title`]). A bare field snapshot
//! supplies the dialogue window ([`crate::dialogue`]). A continuously
//! observed field also supplies the map, sprites and covers
//! ([`Renderer::render_field`]). An observed battle, entry load or defeat hold
//! draws through its owned [`crate::battle::stage::Stage`] presenter and
//! [`crate::display::FieldDisplay`] ([`Renderer::render_battle`]). Each
//! pixel of that window is a palette index of art baked in the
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

use psiv_core::battle::PARTY_SLOTS;
use psiv_data::color::cram_rgb;
use psiv_data::{DialogueSet, GameData, PackOverlay};
use psiv_runtime::{BattleView, DialogueView, Runtime, Session};

use crate::battle::stage::{BattleDriver, ObservedBattle, ObservedPhase, Stage};
use crate::dialogue::{Art, CHOICE_CURSOR_PATTERN, DialogueLayout, MENU_FONT_PNG, Pictures};
use crate::display::{CoverPlane, FieldDisplay, display_off_colour};
use crate::frame::{Frame, HEIGHT, Rect, WIDTH};
use crate::indexed::Indexed;
use crate::surface::Surface;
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
    /// A session mode with screens of its own: a battle, a shop,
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
    /// A map effect or camera state the map layer does not draw: line
    /// scroll, planes scrolled apart or a wrapping map, or a map update or
    /// effect entry the runtime itself reports it cannot apply.
    Effect(String),
    /// A field object the field layer cannot place ([`crate::field`]): a
    /// vehicle, a beam or eclipse-torch object, or an object a scene
    /// rewrote.
    Sprite(String),
    /// A battle presenter that is inactive, not drawable or does not match
    /// the session's active battle, loading snapshot or defeat hold.
    Stage(String),
}

impl fmt::Display for Unsupported {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Unsupported::Mode(mode) => write!(f, "the software frame does not draw the {mode}"),
            Unsupported::Overlay(what) => write!(f, "the software frame does not draw {what}"),
            Unsupported::Art(what) => write!(f, "the software frame cannot draw {what}"),
            Unsupported::Effect(what) => write!(f, "the map layer does not draw {what}"),
            Unsupported::Sprite(what) => write!(f, "the field layer does not place {what}"),
            Unsupported::Stage(what) => write!(f, "the battle stage cannot draw {what}"),
        }
    }
}

impl std::error::Error for Unsupported {}

impl Pictures<Indexed> {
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
            .map(|(x, y, w, h)| crate::Rect::new(x as i32, y as i32, w as i32, h as i32));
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
        Ok(Self {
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
    title: Option<Result<Box<crate::title::TitleArt>, ArtError>>,
    layout: DialogueLayout,
    art: Pictures<Indexed>,
    /// `Pal_Init_Line_3`, the words the window art is baked in, when the pack
    /// carries them.
    baked: Option<[u16; 16]>,
}

impl Renderer {
    /// Loads the dialogue and title art through `pack`. A title error is
    /// reported only when a session enters the title.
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
        let art = Pictures::load(pack, &set, &layout)?;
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
        let title = data.title_palette_cycle().map(|cycle| {
            crate::title::TitleArt::indexed(pack, &set, cycle, data.sound_test()).map(Box::new)
        });
        Ok(Renderer {
            title,
            layout,
            art,
            baked,
        })
    }

    /// The complete retail title when the front door owns the session.
    /// On the field, only the dialogue window has final pixel coverage.
    ///
    /// # Errors
    ///
    /// The session shows something this slice does not draw.
    pub fn render(&self, session: &Session) -> Result<Frame, Unsupported> {
        if let Some(view) = session.title() {
            let art = self
                .title
                .as_ref()
                .ok_or_else(|| Unsupported::Art("title palette cycle missing".into()))?
                .as_ref()
                .map_err(|e| Unsupported::Art(e.0.clone()))?;
            let sample = art.sample(&view);
            let image = art
                .draw(sample.picture)
                .map_err(|e| Unsupported::Art(e.0))?;
            return Ok(sample.frame(&image));
        }
        refuse_unsupported(session, false)?;
        self.with_dialogue(session, Frame::new())
    }

    /// Composes an observed field with live sprite playback, fades, the
    /// dialogue window and the display state. Drawing never steps the clock.
    /// Use [`Frame::covered`] even when the draw succeeds. An opaque cover
    /// resolves the pixels it hides, a partial fade preserves coverage.
    ///
    /// # Errors
    ///
    /// The field or an overlying plane requires unsupported presentation.
    pub fn render_field(
        &self,
        field: &crate::animation::AnimatedField<'_>,
        pack: &PackOverlay,
    ) -> Result<Frame, Unsupported> {
        let session = field.session;
        refuse_unsupported(session, false)?;
        let runtime = session.runtime();
        if runtime.scene_active() || field.animation.faulted || field.animation.scene_window {
            return Err(Unsupported::Overlay(
                "active or retained scene presentation",
            ));
        }
        let display = field.animation.display;
        let cover = display.transition();
        // An entry cover can draw above even the disabled-display backdrop.
        if cover.is_some_and(|cover| cover.kind().plane() == CoverPlane::AboveWindows) {
            return Err(Unsupported::Overlay("a battle entry cover"));
        }
        if let Some(rgb) = display_off_colour(runtime.cram()) {
            let mut frame = Frame::new();
            frame.fill(rgb);
            return Ok(frame);
        }
        if display.poison_flash() {
            if runtime.dialogue_view().is_some() {
                // They share a z-index. Node creation order would decide.
                return Err(Unsupported::Overlay("a dialogue during a poison flash"));
            }
            let mut frame = Frame::new();
            frame.fill([255, 0, 0]);
            return Ok(frame);
        }
        let mut frame = Frame::from_layer(field.field_layer(pack)?);
        if let Some(visual) = cover.and_then(|cover| cover.visual()) {
            visual.draw(&mut frame);
        }
        self.with_dialogue(session, frame)
    }

    /// Composes an observed battle, entry load or defeat game-over hold from
    /// an observation-bound [`ObservedBattle`] and `display`. Drawing never
    /// mutates the session or steps any stage or display clock.
    ///
    /// # Errors
    ///
    /// The session is not in a battle, loading or held battle-defeat state, an
    /// unsupported overlay sits above the battle, the observed stage is
    /// inactive, not drawable or out of sync with the session, or painting
    /// the stage fails.
    pub fn render_battle(
        &self,
        battle: &ObservedBattle<'_>,
        display: FieldDisplay,
    ) -> Result<Frame, Unsupported> {
        let session = battle.session;
        let stage = battle.stage;
        refuse_other_modes(session, false, true)?;
        let runtime = session.runtime();
        let load_view = runtime.battle_load_view();
        let game_over = session.game_over_active();
        let battle_active = session.battle_active();
        refuse_overlays(runtime, battle_active || load_view.is_some())?;

        let cover = display.transition();
        if cover.is_some_and(|cover| cover.kind().plane() == CoverPlane::AboveWindows) {
            return Err(Unsupported::Overlay("a battle entry cover"));
        }
        if display.poison_flash() {
            return Err(Unsupported::Overlay("a field poison flash over battle"));
        }

        if game_over {
            let Some((defeat_sequence, _)) = session.battle_game_over() else {
                return Err(Unsupported::Mode("game over"));
            };
            if !stage.active() || !stage.holding_game_over() {
                return Err(Unsupported::Mode("game over"));
            }
            if battle.phase != ObservedPhase::GameOverHold {
                return Err(Unsupported::Stage(
                    "a stage not observed on the active game-over hold".into(),
                ));
            }
            if battle_active || load_view.is_some() || stage.loading() {
                return Err(Unsupported::Stage(
                    "a stage whose phase disagrees with game-over hold".into(),
                ));
            }
            if !stage.drawable() || stage.driver(Some(session)) != BattleDriver::GameOverHold {
                return Err(Unsupported::Stage("a non-drawable game-over hold".into()));
            }
            let Some(identity) = stage.battle_identity() else {
                return Err(Unsupported::Stage(
                    "a game-over hold with no observed battle identity".into(),
                ));
            };
            if identity.sequence != defeat_sequence {
                return Err(Unsupported::Stage(
                    "a game-over hold whose battle disagrees with the session".into(),
                ));
            }
            let Some(view) = stage.view() else {
                return Err(Unsupported::Stage("a stage with no accepted view".into()));
            };
            if !view.close_ready {
                return Err(Unsupported::Stage(
                    "a battle view that has not closed for game over".into(),
                ));
            }
            if !stage.matches_runtime_setup(runtime, identity.start) {
                return Err(Unsupported::Stage(
                    "a stage whose setup disagrees with the session".into(),
                ));
            }
            verify_visible_stage_enemies(stage, view)?;
            // During GameOverHold the shell runs display_off above Scene covers.
            if let Some(rgb) = display_off_colour(runtime.cram()) {
                let mut frame = Frame::new();
                frame.fill(rgb);
                return Ok(frame);
            }
        } else if let Some(expected_load) = load_view {
            if battle_active {
                return Err(Unsupported::Stage(
                    "a session reporting both battle loading and active battle".into(),
                ));
            }
            if battle.phase != ObservedPhase::Loading {
                return Err(Unsupported::Stage(
                    "a stage not observed on the current loading snapshot".into(),
                ));
            }
            if !stage.active() {
                return Err(Unsupported::Stage(
                    "an inactive stage during battle loading".into(),
                ));
            }
            if stage.holding_game_over() || !stage.loading() {
                return Err(Unsupported::Stage("a stage not in loading phase".into()));
            }
            if !stage.drawable() || stage.driver(Some(session)) != BattleDriver::Loading {
                return Err(Unsupported::Stage("a non-drawable loading stage".into()));
            }
            if stage.loading_view() != Some(expected_load) {
                return Err(Unsupported::Stage(
                    "a loading snapshot that disagrees with the session".into(),
                ));
            }
            if !stage.matches_runtime_setup(runtime, expected_load.start) {
                return Err(Unsupported::Stage(
                    "a loading stage whose setup disagrees with the session".into(),
                ));
            }
            for (slot, &visible) in expected_load.visible_enemies.iter().enumerate() {
                let fighter = (PARTY_SLOTS + slot + 1) as u8;
                if visible && !stage.enemies().any(|enemy| enemy.fighter.get() == fighter) {
                    return Err(Unsupported::Stage(format!(
                        "visible loading enemy fighter {fighter} missing on the stage"
                    )));
                }
            }
        } else if battle_active {
            if battle.phase != ObservedPhase::Active {
                return Err(Unsupported::Stage(
                    "a stage not observed on the current battle frame".into(),
                ));
            }
            if !stage.active() {
                return Err(Unsupported::Stage("an inactive stage during battle".into()));
            }
            if stage.loading() || stage.holding_game_over() {
                return Err(Unsupported::Stage(
                    "a stage whose phase disagrees with active battle".into(),
                ));
            }
            if !stage.drawable() || stage.driver(Some(session)) != BattleDriver::Session {
                return Err(Unsupported::Stage("a non-drawable battle stage".into()));
            }
            let Some(identity) = session.battle_identity() else {
                return Err(Unsupported::Stage(
                    "an active battle without session identity".into(),
                ));
            };
            if stage.battle_identity() != Some(identity) {
                return Err(Unsupported::Stage(
                    "a stage whose battle identity disagrees with the session".into(),
                ));
            }
            if !stage.matches_runtime_setup(runtime, identity.start) {
                return Err(Unsupported::Stage(
                    "a stage whose setup disagrees with the session".into(),
                ));
            }
            let Some(view) = stage.view() else {
                return Err(Unsupported::Stage("a stage with no accepted view".into()));
            };
            if !session.battle_view_matches(view) {
                return Err(Unsupported::Stage(
                    "a battle view that disagrees with the session".into(),
                ));
            }
            verify_visible_stage_enemies(stage, view)?;
        } else {
            return Err(Unsupported::Mode("field"));
        }

        let mut surface = Surface::default();
        stage.draw(&mut surface).map_err(Unsupported::Art)?;
        let mut frame = Frame::from_layer(surface.layer());
        let full = Rect::new(0, 0, WIDTH as i32, HEIGHT as i32);
        if let Err(coverage) = frame.covered(full) {
            return Err(Unsupported::Art(coverage.to_string()));
        }
        // Only Scene-plane covers (e.g., the game-over SceneFadeOut) sit above
        // the battle surface; Field-plane covers sit behind it.
        if let Some(visual) = cover
            .filter(|cover| cover.kind().plane() == CoverPlane::Scene)
            .and_then(crate::transitions::Transition::visual)
        {
            visual.draw(&mut frame);
        }
        Ok(frame)
    }

    fn with_dialogue(&self, session: &Session, mut frame: Frame) -> Result<Frame, Unsupported> {
        let runtime = session.runtime();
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
        for blit in &list.blits {
            let (picture, src, dest) =
                self.art
                    .resolve(self.layout.origin(), blit)
                    .ok_or_else(|| {
                        Unsupported::Art(match blit.art {
                            Art::Portrait(id) => format!("portrait {id}"),
                            _ => "the YES/NO window".into(),
                        })
                    })?;
            for dy in 0..src.height {
                for dx in 0..src.width {
                    let (px, py) = (src.x + dx, src.y + dy);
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
                    frame.put(dest.x + dx, dest.y + dy, colour);
                }
            }
        }
        Ok(())
    }
}

fn verify_visible_stage_enemies(stage: &Stage, view: &BattleView) -> Result<(), Unsupported> {
    for status in &view.enemies {
        if status.visible
            && !stage.enemies().any(|enemy| {
                enemy.fighter.get() == status.fighter
                    && enemy.enemy_id == status.enemy_id
                    && enemy.visible
            })
        {
            return Err(Unsupported::Stage(format!(
                "visible enemy fighter {} missing or mismatched on the stage",
                status.fighter
            )));
        }
    }
    Ok(())
}

fn refuse_other_modes(
    session: &Session,
    camp_allowed: bool,
    battle_allowed: bool,
) -> Result<(), Unsupported> {
    let modes = [
        (session.title().is_some(), "title"),
        (session.game_over_active() && !battle_allowed, "game over"),
        (session.battle_active() && !battle_allowed, "battle"),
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
    Ok(())
}

fn refuse_overlays(runtime: &Runtime, in_battle_plane: bool) -> Result<(), Unsupported> {
    let entry_screen = runtime.battle_entry_screen().is_some()
        && !(in_battle_plane && runtime.battle_load_view().is_some());
    // Retail `RunEventBattle` (`ps4.asm:120803`) runs after `FieldRoutine_Cutscene`
    // returns and `GameMode_LoadBattle` (`ps4.asm:9911`) replaces VRAM/CRAM; while
    // `SceneRunner` stays parked at `Blocked::Battle` (`scene_event & 0x8000`), no
    // panel cutscene plane draws above battle loading or active battle.
    let panel_cutscene = !in_battle_plane
        && runtime
            .scene_event()
            .is_some_and(|event| event.0 & 0x8000 != 0);
    let overlays = [
        (
            runtime.event_battle_entry_band().is_some(),
            "a battle's entry band",
        ),
        (entry_screen, "a battle's entry screen"),
        (panel_cutscene, "a panel cutscene"),
    ];
    if let Some((_, overlay)) = overlays.into_iter().find(|(active, _)| *active) {
        return Err(Unsupported::Overlay(overlay));
    }
    Ok(())
}

/// Refuses a session whose screen this slice does not draw. With
/// `camp_allowed`, the camp passes: its windows sit over the field's planes,
/// which stay up under them (the map layer, [`crate::map`]).
pub(crate) fn refuse_unsupported(session: &Session, camp_allowed: bool) -> Result<(), Unsupported> {
    refuse_other_modes(session, camp_allowed, false)?;
    refuse_overlays(session.runtime(), false)
}
