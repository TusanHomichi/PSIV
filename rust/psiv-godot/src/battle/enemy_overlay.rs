//! Runtime composition for retail enemy dynamic-tile replacements.
//!
//! The pack stores one full body-sized image per descriptor frame.  The image
//! is not alpha-stacked over the body wholesale: each descriptor declares the
//! body rectangles whose pattern names point at its destination tile run, and
//! those rectangles are blitted into a copy of the body.  That preserves the
//! VDP's replacement semantics, including transparent colour zero clearing a
//! pixel from the old body.

use godot::builtin::{Rect2i, Vector2i};
use godot::classes::{Image, ImageTexture};
use godot::prelude::*;
use serde::Deserialize;

#[derive(Clone, Deserialize)]
pub(super) struct EnemyOverlayFile {
    pub(super) enemies: Vec<EnemyOverlayFileEntry>,
}

#[derive(Clone, Deserialize)]
pub(super) struct EnemyOverlayFileEntry {
    pub(super) id: u16,
    pub(super) pieces: Vec<EnemyOverlayPieceFile>,
}

#[derive(Clone, Deserialize)]
pub(super) struct EnemyOverlayPieceFile {
    pub(super) enabled: bool,
    pub(super) initial_png: Option<String>,
    pub(super) frames: Vec<EnemyOverlayFrameFile>,
    pub(super) durations: Vec<u8>,
    pub(super) placements: Vec<EnemyOverlayPlacementFile>,
}

#[derive(Clone, Deserialize)]
pub(super) struct EnemyOverlayFrameFile {
    pub(super) png: String,
}

#[derive(Clone, Deserialize)]
pub(super) struct EnemyOverlayPlacementFile {
    pub(super) offset_pixels: [i32; 2],
    pub(super) size_pixels: [i32; 2],
}

/// `battle/art/enemy_attacks.json`: exact attack-object frame sheets. The
/// index also carries partial/deferred enemies with no frame paths, so a
/// missing asset cannot silently become a guessed animation.
#[derive(Clone, Deserialize)]
pub(super) struct EnemyAttackArtFile {
    pub(super) enemies: Vec<EnemyAttackArtFileEntry>,
}

#[derive(Clone, Deserialize)]
pub(super) struct EnemyAttackArtFileEntry {
    pub(super) id: u16,
    pub(super) status: String,
    pub(super) movement: EnemyAttackMovementFile,
    #[serde(default)]
    pub(super) palette_line: Option<u8>,
    #[serde(default)]
    pub(super) palette_overrides: std::collections::BTreeMap<usize, u16>,
    #[serde(default)]
    pub(super) origin_pixels: Option<[i32; 2]>,
    #[serde(default)]
    pub(super) frames: Vec<EnemyAttackFrameFile>,
}

#[derive(Clone, Deserialize)]
pub(super) struct EnemyAttackMovementFile {
    pub(super) status: String,
    pub(super) runtime: EnemyAttackRuntimeMotion,
}

#[derive(Clone, Deserialize)]
pub(super) struct EnemyAttackRuntimeMotion {
    pub(super) kind: String,
    pub(super) initial_offset_pixels: [i32; 2],
    pub(super) step_pixels: [i32; 2],
    #[serde(default)]
    pub(super) limit_offset_pixels: Option<[i32; 2]>,
}

#[derive(Clone, Deserialize)]
pub(super) struct EnemyAttackFrameFile {
    pub(super) index: usize,
    pub(super) low_priority_png: String,
    pub(super) high_priority_png: String,
    pub(super) duration: u8,
}

struct RuntimePiece {
    initial: Gd<Image>,
    frames: Vec<Gd<Image>>,
    durations: Vec<u8>,
    placements: Vec<EnemyOverlayPlacementFile>,
    frame: usize,
    timer: u8,
    frozen: bool,
}

pub(super) struct AnimationPiece {
    pub(super) initial: Gd<Image>,
    pub(super) frames: Vec<Gd<Image>>,
    pub(super) durations: Vec<u8>,
    pub(super) placements: Vec<EnemyOverlayPlacementFile>,
}

/// Godot-side attack layer. The PNGs are line-relative and are recoloured by
/// `BattleArt`, just like the enemy body; this object owns only the texture
/// sequence and normalized motion track.
#[derive(Clone)]
pub(super) struct AttackAnimation {
    pub(super) frames: Vec<Gd<ImageTexture>>,
    pub(super) high_frames: Vec<Gd<ImageTexture>>,
    pub(super) origin_pixels: Vector2i,
    pub(super) initial_offset_pixels: Vector2i,
    pub(super) step_pixels: Vector2i,
    pub(super) limit_offset_pixels: Option<Vector2i>,
}

/// The live animation state for one enemy node.
pub(super) struct EnemyAnimation {
    base: Gd<Image>,
    pieces: Vec<RuntimePiece>,
    output: Gd<Image>,
    texture: Gd<ImageTexture>,
    attack: Option<AttackAnimation>,
}

impl EnemyAnimation {
    pub(super) fn new(
        base: Gd<Image>,
        pieces: Vec<AnimationPiece>,
        attack: Option<AttackAnimation>,
        initial_phase_ticks: usize,
    ) -> Option<Self> {
        if pieces.is_empty() && attack.is_none() {
            return None;
        }
        let runtime = pieces
            .into_iter()
            .map(|piece| {
                let (frame, timer) =
                    clock_at_phase(piece.frames.len(), &piece.durations, initial_phase_ticks);
                RuntimePiece {
                    initial: piece.initial,
                    frames: piece.frames,
                    durations: piece.durations,
                    placements: piece.placements,
                    frame,
                    timer,
                    frozen: false,
                }
            })
            .collect();
        let output = base.duplicate_resource();
        let mut animation = Self {
            texture: ImageTexture::create_from_image(&output)?,
            output,
            base,
            pieces: runtime,
            attack,
        };
        animation.rebuild()?;
        Some(animation)
    }

    pub(super) fn texture(&self) -> Gd<ImageTexture> {
        self.texture.clone()
    }

    /// Each piece's `(frame, timer)`, the pair the cartridge keeps in its
    /// enemy sprite object (`$FFFFEA00 + $20 * piece`, words at `$0E`).
    pub(super) fn clocks(&self) -> Vec<(usize, u8)> {
        self.pieces
            .iter()
            .map(|piece| (piece.frame, piece.timer))
            .collect()
    }

    pub(super) fn attack_spec(&self) -> Option<AttackAnimation> {
        self.attack.clone()
    }

    /// Advance exactly one game update.  The Python decoder records the
    /// retail timer byte, whose state lasts `duration + 1` update calls.
    pub(super) fn advance(&mut self) -> Option<Gd<ImageTexture>> {
        let mut changed = false;
        for piece in &mut self.pieces {
            if !piece.frozen {
                changed |= advance_clock(&mut piece.frame, &mut piece.timer, &piece.durations);
            }
        }
        if !changed {
            return None;
        }
        self.rebuild().map(|_| self.texture())
    }

    /// Applies an object pose after the art update, in the frame's view order.
    pub(super) fn set_frozen_piece(
        &mut self,
        pose: Option<(usize, usize)>,
    ) -> Option<Gd<ImageTexture>> {
        for piece in &mut self.pieces {
            piece.frozen = false;
        }
        if let Some((index, frame)) = pose {
            let piece = self.pieces.get_mut(index)?;
            let changed = piece.frame != frame;
            piece.frame = frame;
            piece.frozen = true;
            if !changed {
                return None;
            }
            self.rebuild()?;
            return Some(self.texture());
        }
        None
    }

    /// Redraws the body with each piece's current frame into the one
    /// texture the enemy node shows.
    fn rebuild(&mut self) -> Option<()> {
        let image = &mut self.output;
        image.copy_from(&self.base);
        for piece in &self.pieces {
            let frame = piece.frames.get(piece.frame).unwrap_or(&piece.initial);
            for placement in &piece.placements {
                let [x, y] = placement.offset_pixels;
                let [width, height] = placement.size_pixels;
                if width <= 0 || height <= 0 || x < 0 || y < 0 {
                    godot_error!(
                        "battle enemy overlay has invalid placement ({x},{y}) {width}x{height}"
                    );
                    return None;
                }
                image.blit_rect(
                    frame,
                    Rect2i::new(Vector2i::new(x, y), Vector2i::new(width, height)),
                    Vector2i::new(x, y),
                );
            }
        }
        self.texture.update(&self.output);
        Some(())
    }
}

/// Advances one overlay piece using the retail timer-byte convention. A
/// decoded duration of `n` keeps the current frame for `n + 1` updates: the
/// byte is decremented to zero before the next source pattern is selected.
fn advance_clock(frame: &mut usize, timer: &mut u8, durations: &[u8]) -> bool {
    if durations.len() <= 1 {
        return false;
    }
    if *timer > 0 {
        *timer -= 1;
        return false;
    }
    *frame = (*frame + 1) % durations.len();
    *timer = durations.get(*frame).copied().unwrap_or_default();
    true
}

/// Builds the live clock state after an elapsed phase offset. The phase is in
/// overlay-clock ticks, rather than a frame index: the three Zoran pieces
/// have different cadences, so one shared frame index cannot describe the
/// receipt state.
fn clock_at_phase(frame_count: usize, durations: &[u8], phase: usize) -> (usize, u8) {
    if frame_count <= 1 || durations.len() <= 1 {
        return (0, 0);
    }
    let mut frame = 0;
    let mut timer = 0;
    for _ in 0..phase {
        advance_clock(&mut frame, &mut timer, durations);
    }
    (frame, timer)
}

#[cfg(test)]
mod tests {
    use super::{EnemyAttackFrameFile, advance_clock, clock_at_phase};

    #[test]
    fn attack_frames_require_both_priority_surfaces() {
        let old = r#"{"index":0,"png":"canonical.png","duration":2}"#;
        let error = serde_json::from_str::<EnemyAttackFrameFile>(old)
            .err()
            .unwrap();
        assert!(error.to_string().contains("low_priority_png"));
        let current = r#"{"index":0,"png":"canonical.png","low_priority_png":"low.png","high_priority_png":"high.png","duration":2}"#;
        let frame = serde_json::from_str::<EnemyAttackFrameFile>(current).unwrap();
        assert_eq!(frame.low_priority_png, "low.png");
        assert_eq!(frame.high_priority_png, "high.png");
        let missing_high = r#"{"index":0,"low_priority_png":"low.png","duration":2}"#;
        assert!(serde_json::from_str::<EnemyAttackFrameFile>(missing_high).is_err());
    }

    #[test]
    fn zero_phase_preserves_the_initial_frame() {
        assert_eq!(clock_at_phase(4, &[8, 8, 8, 8], 0), (0, 0));
    }

    /// Full three-member options: one initial call plus fourteen counted
    /// calls. Counting the two upload holds as calls reproduces the finding.
    #[test]
    fn opening_zoran_middle_piece_stays_on_frame_zero_at_full_options() {
        assert_eq!(clock_at_phase(3, &[4, 4, 4], 15).0, 0);
        assert_eq!(clock_at_phase(3, &[4, 4, 4], 17).0, 1);
    }

    #[test]
    fn the_pre_fade_enemy_update_selects_frame_one() {
        // `GameMode_LoadBattle` calls `Battle_UpdateEnemySprites` once before
        // `loc_6B20`. `EnemySprites_Animate` decrements zero to $FF, then
        // increments the frame byte before selecting its source patterns.
        assert_eq!(clock_at_phase(4, &[6, 6, 6, 6], 1), (1, 6));
    }

    #[test]
    fn receipt_phase_reaches_the_three_piece_zoran_tuple() {
        // The tick-200 screenshot shows the previous render: 170 rendered
        // advances reach the captured texture. Phase 20 accounts for the
        // update the capture never sees; the receipt tuple below was
        // verified against the decoded frame-25000 plane/VRAM cells.
        let mut clocks = [
            clock_at_phase(4, &[8, 8, 8, 8], 20),
            clock_at_phase(3, &[4, 4, 4], 20),
            clock_at_phase(3, &[20, 4, 4], 20),
        ];
        for _ in 0..170 {
            advance_clock(&mut clocks[0].0, &mut clocks[0].1, &[8, 8, 8, 8]);
            advance_clock(&mut clocks[1].0, &mut clocks[1].1, &[4, 4, 4]);
            advance_clock(&mut clocks[2].0, &mut clocks[2].1, &[20, 4, 4]);
        }
        assert_eq!(clocks.map(|(frame, _)| frame), [2, 2, 1]);
    }
}
