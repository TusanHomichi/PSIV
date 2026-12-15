//! Retail-timed presentation transitions.
//!
//! The cartridge does not tween a transparent black layer.  Its palette
//! helpers rewrite CRAM in seven increments between the full palette and
//! black, with the visible step held for two frames.  This small state machine
//! keeps that cadence in integer frames. See `docs/field/TRANSITIONS_DECODED.md`
//! for tape 07's doorway and scene ages and tape 01's title hand-off.
//! The caller owns the clock. Reading a visual never advances it or draws
//! pixels into a [`crate::Frame`].

use crate::{HEIGHT, Rect, WIDTH};

/// Number of steps from transparent to opaque.
pub const PALETTE_LEVELS: u8 = 7;

/// A transition requested by the field presentation seam.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransitionKind {
    /// Doorway/map-change fade-through-black: 13 out, 54 black, 13 in.
    Doorway,
    /// Cutscene initialization off a palette that is not live: fade to
    /// black and hold until the scene's first presentation window is ready.
    /// On a live one the scene's `InitVRAMAndCRAM` fades the CRAM itself.
    SceneStart,
    /// The title hand-off's centered screen wipe.  The Godot field has no
    /// title plane, so this is used as a matching black-to-field reveal.
    GameStart,
    /// A field load's black rows and `Pal_FadeIn` ramp: a cutscene's field
    /// reload, a teleport's destination load, and a scene's `FadeIn` off a
    /// palette that is not live (on a live one the CRAM model draws it).
    /// The runtime owns the blocking and the rows; this is the renderer's
    /// 13-step black ramp at their end.
    SceneFadeIn,
    /// `PalFadeOut_ClrSpriteTbl`: a teleport's (`MenuExit_Teleport`) over
    /// the field being left, and a scene's `FadeOut` off a palette that is
    /// not live.
    SceneFadeOut,
    /// One frame of a uniform screen the runtime chose, as a CRAM word: a
    /// battle's white hold and fade
    /// (`psiv_runtime::Runtime::battle_entry_screen`). The shell sets it
    /// again on every frame the runtime still shows it.
    Screen(u16),
    /// Runtime-owned opaque rows on the retail surface, over field windows.
    Band(psiv_runtime::EventBattleBand),
}

/// The solid colour used by the current palette ramp.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransitionColor {
    Black,
    /// The colour a CRAM word shows, opaque.
    Cram(u16),
}

/// What the renderer needs for one frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransitionVisual {
    pub color: TransitionColor,
    /// Quantized CRAM level, 0 = transparent and 7 = opaque.
    pub level: u8,
    pub geometry: TransitionGeometry,
}

impl TransitionVisual {
    /// Intermediate *cover* steps on an already rendered picture. Live
    /// cartridge palette writes happen separately in the runtime. For a
    /// stand-in black cover use the same nearest-byte transfer in software
    /// and on the GPU, independent of fixed-function blending precision.
    #[must_use]
    pub fn black_ramp(self) -> Option<[u8; 256]> {
        if self.color != TransitionColor::Black || !(1..PALETTE_LEVELS).contains(&self.level) {
            return None;
        }
        let levels = u16::from(PALETTE_LEVELS);
        let keep = levels - u16::from(self.level);
        Some(std::array::from_fn(|byte| {
            ((byte as u16 * keep + levels / 2) / levels) as u8
        }))
    }

    /// Whether this visual opaquely fills every pixel of the 320x224 retail
    /// surface, completely occluding all lower layers.
    #[must_use]
    pub(crate) const fn is_opaque_full_screen(self) -> bool {
        if self.level != PALETTE_LEVELS {
            return false;
        }
        match self.geometry {
            TransitionGeometry::Full => true,
            TransitionGeometry::Band(rect) => {
                rect.x <= 0
                    && rect.y <= 0
                    && rect.x.saturating_add(rect.width) >= WIDTH as i32
                    && rect.y.saturating_add(rect.height) >= HEIGHT as i32
            }
            TransitionGeometry::Wipe(_) => false,
        }
    }

    /// Whether this visual opaquely fills every pixel of the 320x224 retail
    /// surface under `style`, completely occluding all lower layers.
    #[must_use]
    pub(crate) fn is_opaque_full_screen_for(
        self,
        style: crate::display::PresentationStyle,
    ) -> bool {
        if !self.is_opaque_full_screen() {
            return false;
        }
        crate::display::rgba_f32_to_u8(self.fill(style))[3] == 255
    }

    /// Solid rect colour for this cover. Partial black instead uses the
    /// transfer returned by [`Self::black_ramp`] on the layers below it.
    #[must_use]
    pub fn fill(self, style: crate::display::PresentationStyle) -> [f32; 4] {
        match self.color {
            TransitionColor::Black => [0.0, 0.0, 0.0, 1.0],
            TransitionColor::Cram(word) => {
                crate::display::cram_transition_color(psiv_data::color::cram_rgb(word), style)
            }
        }
    }

    /// The geometry and palette level on an unscaled retail surface.
    pub(crate) fn draw(self, frame: &mut crate::Frame) {
        self.draw_with_style(frame, crate::display::PresentationStyle::Retail);
    }

    /// The geometry, palette level and render-time accessibility style on an
    /// unscaled retail surface.
    pub(crate) fn draw_with_style(
        self,
        frame: &mut crate::Frame,
        style: crate::display::PresentationStyle,
    ) {
        if self.geometry == TransitionGeometry::Full && self.level != PALETTE_LEVELS {
            if let Some(channels) = self.black_ramp() {
                frame.darken(&channels);
            }
            return;
        }
        let color = crate::display::rgba_f32_to_u8(self.fill(style));
        for rect in self.geometry.retail_rects().into_iter().flatten() {
            frame.blend_rect(rect, color);
        }
    }
}

/// The area covered by a transition. Only the battle band stays fixed to
/// the retail surface when the presentation extends beyond it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransitionGeometry {
    Full,
    Band(Rect),
    Wipe(Wipe),
}

impl TransitionGeometry {
    /// Cover rectangles in the host's world coordinates, in drawing order.
    /// The camera view includes spare margins. Only the reveal window grows
    /// with a wider field. Battle entry bands stay on the centred 320×224 area.
    #[must_use]
    pub fn rects_over(self, view: [f32; 4], field: [f32; 2]) -> [Option<[f32; 4]>; WIPE_RECTS] {
        let [x, y, width, height] = view;
        let mut rects = [None; WIPE_RECTS];
        match self {
            Self::Full => rects[0] = Some(view),
            Self::Band(rect) => {
                rects[0] = Some([
                    x + (width - WIDTH as f32) / 2.0 + rect.x as f32,
                    y + (height - HEIGHT as f32) / 2.0 + rect.y as f32,
                    rect.width as f32,
                    rect.height as f32,
                ]);
            }
            Self::Wipe(wipe) => {
                // Round outwards from the centre. Snapping a fractional
                // origin can otherwise lose a device pixel at 3× zoom.
                let half_w = (width / 2.0).ceil();
                let half_h = (height / 2.0).ceil();
                let outer = [
                    x + width / 2.0 - half_w,
                    y + height / 2.0 - half_h,
                    half_w * 2.0,
                    half_h * 2.0,
                ];
                rects = wipe.rects_over(outer, field).map(Some);
            }
        }
        rects.map(|slot| slot.filter(|[_, _, w, h]| *w > 0.0 && *h > 0.0))
    }

    /// The same cover clipped by the unscaled game frame at draw time.
    #[must_use]
    pub fn retail_rects(self) -> [Option<Rect>; WIPE_RECTS] {
        let field = [WIDTH as f32, HEIGHT as f32];
        self.rects_over([0.0, 0.0, field[0], field[1]], field)
            .map(|slot| slot.map(|[x, y, w, h]| Rect::new(x as i32, y as i32, w as i32, h as i32)))
    }
}

/// The four pieces around the open window, in drawing order.
pub const WIPE_RECTS: usize = 4;

/// Tape 01, frames 880..887. The field reveals the centre in eighths.
/// The closed first frame uses [`TransitionGeometry::Full`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Wipe {
    age: u16,
}

impl Wipe {
    const FRAMES: u16 = 8;

    /// Top, bottom, left and right covers on the retail surface. Each
    /// eighth of 320x224 and both of its margins are whole pixels.
    #[must_use]
    pub fn retail_rects(self) -> [Rect; WIPE_RECTS] {
        self.rects_in([0.0, 0.0, WIDTH as f32, HEIGHT as f32])
            .map(|[x, y, w, h]| Rect::new(x as i32, y as i32, w as i32, h as i32))
    }

    /// Top, bottom, left and right covers in the supplied coordinate space.
    /// Each rectangle is `[x, y, width, height]`. Keep fractional coordinates so
    /// the shell can use the same edges on a wider, subpixel surface.
    #[must_use]
    pub fn rects_in(self, surface: [f32; 4]) -> [[f32; 4]; WIPE_RECTS] {
        self.rects_over(surface, [surface[2], surface[3]])
    }

    /// The aperture opens over the centred game surface. Black extends
    /// through the rest of the camera view. Window margins must not make
    /// the first step larger than 40 x 28 on a 320 x 224 field.
    #[must_use]
    pub fn rects_over(
        self,
        [x, y, width, height]: [f32; 4],
        field: [f32; 2],
    ) -> [[f32; 4]; WIPE_RECTS] {
        let opening = f32::from(self.age) / f32::from(Self::FRAMES);
        let w = (field[0] * opening).min(width);
        let h = (field[1] * opening).min(height);
        let left = x + (width - w) / 2.0;
        let top = y + (height - h) / 2.0;
        let right = left + w;
        let bottom = top + h;
        [
            [x, y, width, (top - y).max(0.0)],
            [x, bottom, width, (y + height - bottom).max(0.0)],
            [x, top, (left - x).max(0.0), h],
            [right, top, (x + width - right).max(0.0), h],
        ]
    }
}

/// Frame counter and retail timing for one active transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Transition {
    kind: TransitionKind,
    age: u16,
    frames: Option<u16>,
}

impl Transition {
    #[must_use]
    pub fn new(kind: TransitionKind) -> Self {
        Self {
            kind,
            age: 0,
            frames: None,
        }
    }

    /// Fade in after a field reload. Only this cover takes its duration
    /// from the runtime. A longer load extends the initial black hold.
    #[must_use]
    pub fn reload_fade_in(frames: u16) -> Self {
        Self {
            kind: TransitionKind::SceneFadeIn,
            age: 0,
            frames: Some(frames),
        }
    }

    /// Advances one renderer frame. Returns true once the measured sequence
    /// has completed.
    pub fn tick(&mut self) -> bool {
        if !self.finished() {
            self.age = self.age.saturating_add(1);
        }
        self.finished()
    }

    #[must_use]
    pub fn finished(self) -> bool {
        self.age >= self.duration()
    }

    /// Returns the stepped visual for the current age. A transition can
    /// remain active without a cover, as at the end of the title hand-off.
    #[must_use]
    pub fn visual(self) -> Option<TransitionVisual> {
        match self.kind {
            TransitionKind::Doorway => self.doorway_visual(),
            TransitionKind::SceneStart => self.scene_start_visual(),
            TransitionKind::GameStart => self.game_start_visual(),
            TransitionKind::SceneFadeIn => self.scene_fade_in_visual(),
            TransitionKind::SceneFadeOut => self.scene_fade_out_visual(),
            TransitionKind::Screen(word) => (!self.finished()).then_some(TransitionVisual {
                color: TransitionColor::Cram(word),
                level: PALETTE_LEVELS,
                geometry: TransitionGeometry::Full,
            }),
            // `loc_58498` replaces half-open rows on plane A.
            TransitionKind::Band(band) => (!self.finished()).then(|| TransitionVisual {
                color: TransitionColor::Cram(band.word),
                level: PALETTE_LEVELS,
                geometry: TransitionGeometry::Band(Rect::new(
                    0,
                    i32::from(band.top),
                    WIDTH as i32,
                    i32::from(band.bottom - band.top),
                )),
            }),
        }
    }

    /// The shell uses the kind to place the cover among its other layers.
    #[must_use]
    pub fn kind(self) -> TransitionKind {
        self.kind
    }

    fn duration(self) -> u16 {
        if let Some(frames) = self.frames {
            return frames;
        }
        match self.kind {
            TransitionKind::Doorway => 80,
            TransitionKind::SceneStart => 37,
            TransitionKind::GameStart => 18,
            TransitionKind::SceneFadeIn | TransitionKind::SceneFadeOut => 14,
            TransitionKind::Screen(_) | TransitionKind::Band(_) => 1,
        }
    }

    fn doorway_visual(self) -> Option<TransitionVisual> {
        if self.finished() {
            return None;
        }
        let level = match self.age {
            0 => return None,
            1..=13 => step_up(self.age),
            14..=67 => PALETTE_LEVELS,
            68..=79 => step_down(self.age - 67),
            _ => return None,
        };
        Some(black(level))
    }

    fn scene_start_visual(self) -> Option<TransitionVisual> {
        if self.finished() {
            return None;
        }
        let level = match self.age {
            0 => PALETTE_LEVELS,
            1..=13 => step_up(self.age),
            14..=36 => PALETTE_LEVELS,
            _ => return None,
        };
        Some(black(level))
    }

    fn game_start_visual(self) -> Option<TransitionVisual> {
        if self.finished() || self.age >= Wipe::FRAMES {
            return None;
        }
        Some(TransitionVisual {
            color: TransitionColor::Black,
            level: PALETTE_LEVELS,
            geometry: if self.age == 0 {
                TransitionGeometry::Full
            } else {
                TransitionGeometry::Wipe(Wipe { age: self.age })
            },
        })
    }

    fn scene_fade_in_visual(self) -> Option<TransitionVisual> {
        if self.finished() {
            return None;
        }
        let display_enable = self.duration().saturating_sub(14);
        Some(black(PALETTE_LEVELS.saturating_sub(step_up(
            self.age.saturating_sub(display_enable),
        ))))
    }

    fn scene_fade_out_visual(self) -> Option<TransitionVisual> {
        if self.finished() {
            return None;
        }
        Some(black(step_up(self.age)))
    }
}

fn black(level: u8) -> TransitionVisual {
    TransitionVisual {
        color: TransitionColor::Black,
        level,
        geometry: TransitionGeometry::Full,
    }
}

/// Retail holds each palette level for two frames. The first changed frame is
/// level one; the 13th frame reaches level seven (black/full white).
fn step_up(frame: u16) -> u8 {
    (frame.div_ceil(2) as u8).min(PALETTE_LEVELS)
}

fn step_down(frame: u16) -> u8 {
    PALETTE_LEVELS.saturating_sub(step_up(frame))
}

/// The cover left once a runtime-owned palette fade-in
/// (`VariablePaletteFade` or `TwoLinePaletteFade` up) starts. A scene's
/// `LoadMap` emits `MapChanged`, which starts the 80-frame doorway cover;
/// the fade that follows reveals the map from black through the CRAM
/// itself, so the doorway's hold would mask it. Every other cover stays.
#[must_use]
pub fn after_palette_fade_in(cover: Option<Transition>) -> Option<Transition> {
    cover.filter(|transition| transition.kind != TransitionKind::Doorway)
}
