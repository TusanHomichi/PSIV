//! Runtime composition for retail enemy dynamic-tile replacements.
//!
//! The pack stores one full body-sized image per descriptor frame.  The image
//! is not alpha-stacked over the body wholesale: each descriptor declares the
//! body rectangles whose pattern names point at its destination tile run, and
//! those rectangles are blitted into a copy of the body.  That preserves the
//! VDP's replacement semantics, including transparent colour zero clearing a
//! pixel from the old body.

use crate::{Rect, surface::Sheet};
use psiv_data::EnemyOverlayEntry;
use psiv_runtime::{BattleFrame, BattleView};

struct Piece {
    initial: Sheet,
    frames: Vec<Sheet>,
    durations: Vec<u8>,
    placements: Vec<Rect>,
    frame: usize,
    timer: u8,
    frozen: bool,
}

/// Replaces the visible patterns in one slot. Only the runtime's overlay
/// step and a new object pose can change the picture. Taking a picture
/// twice, including during an upload hold, never advances either clock.
pub struct EnemyBody {
    base: Sheet,
    pieces: Vec<Piece>,
    output: Option<Sheet>,
}

/// Consume the runtime frame before applying its view. Only this operation
/// can step the existing pieces (GameMode_Battle, ps4.asm:947-966). A
/// display refresh and an upload hold cannot request an extra update.
pub(super) fn observe_loop<'a>(
    frame: BattleFrame,
    bodies: impl IntoIterator<Item = &'a mut EnemyBody>,
) -> Result<BattleView, String> {
    let view = frame.view.ok_or("no battle view")?;
    if frame.advance_enemy_overlays {
        for body in bodies {
            body.advance();
        }
    }
    Ok(view)
}

impl EnemyBody {
    pub(super) fn still(base: Sheet) -> Self {
        Self {
            base,
            pieces: Vec::new(),
            output: None,
        }
    }

    /// Build the complete animation before replacing any tiles. A client
    /// that reports a corrupt overlay can still display the base pose.
    pub(super) fn install_overlays(
        &mut self,
        overlays: Option<&EnemyOverlayEntry>,
        phase: usize,
        mut load: impl FnMut(&str) -> Result<Sheet, String>,
    ) -> Result<(), String> {
        let base = &self.base;
        let mut pieces = Vec::new();
        for piece in overlays.into_iter().flat_map(|entry| &entry.pieces) {
            if !piece.enabled || piece.placements.is_empty() {
                continue;
            }
            if piece.frames.is_empty() || piece.frames.len() != piece.durations.len() {
                return Err(format!(
                    "overlay has {} frames and {} durations",
                    piece.frames.len(),
                    piece.durations.len()
                ));
            }
            let initial = load(
                piece
                    .initial_png
                    .as_deref()
                    .ok_or("overlay has no initial picture")?,
            )?;
            let frames = piece
                .frames
                .iter()
                .map(|frame| load(&frame.png))
                .collect::<Result<Vec<_>, _>>()?;
            let mut placements = Vec::new();
            for placement in &piece.placements {
                let [x, y] = placement.offset_pixels;
                let [width, height] = placement.size_pixels;
                let rect = Rect::new(x, y, width, height);
                if !base.contains(rect)
                    || !initial.contains(rect)
                    || frames.iter().any(|frame| !frame.contains(rect))
                {
                    return Err(format!(
                        "overlay rectangle {rect:?} leaves the body or a replacement frame"
                    ));
                }
                placements.push(rect);
            }
            let (frame, timer) = clock_at_phase(frames.len(), &piece.durations, phase);
            pieces.push(Piece {
                initial,
                frames,
                durations: piece.durations.clone(),
                placements,
                frame,
                timer,
                frozen: false,
            });
        }
        self.output = (!pieces.is_empty()).then(|| base.clone());
        self.pieces = pieces;
        self.rebuild();
        Ok(())
    }

    #[must_use]
    pub fn animated(&self) -> bool {
        !self.pieces.is_empty()
    }

    #[must_use]
    pub fn picture(&self) -> &Sheet {
        self.output.as_ref().unwrap_or(&self.base)
    }

    /// The frame and timer words at $0E in each enemy sprite object
    /// ($FFFFEA00 + $20 times the piece index).
    #[must_use]
    pub fn clocks(&self) -> Vec<(usize, u8)> {
        self.pieces
            .iter()
            .map(|piece| (piece.frame, piece.timer))
            .collect()
    }

    /// One update of a standalone body. The stage keeps its bodies
    /// private and updates all of them from a single runtime frame.
    pub fn advance(&mut self) -> bool {
        let mut changed = false;
        for piece in &mut self.pieces {
            if !piece.frozen {
                changed |= advance_clock(&mut piece.frame, &mut piece.timer, &piece.durations);
            }
        }
        if changed {
            self.rebuild();
        }
        changed
    }

    /// Apply the pose after the art update. Unfreezing resumes the old
    /// timer, even when the pose kept the same frame.
    pub fn set_frozen_piece(&mut self, pose: Option<(usize, usize)>) -> bool {
        for piece in &mut self.pieces {
            piece.frozen = false;
        }
        let Some((index, frame)) = pose else {
            return false;
        };
        let Some(piece) = self.pieces.get_mut(index) else {
            return false;
        };
        piece.frozen = true;
        if piece.frame == frame {
            return false;
        }
        piece.frame = frame;
        self.rebuild();
        true
    }

    fn rebuild(&mut self) {
        let Some(output) = self.output.as_mut() else {
            return;
        };
        output.rgba_mut().copy_from_slice(self.base.rgba());
        for piece in &self.pieces {
            let current = piece.frames.get(piece.frame).unwrap_or(&piece.initial);
            for &rect in &piece.placements {
                output
                    .replace_rect(current, rect)
                    .expect("all replacement rectangles checked at load");
            }
        }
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
    use super::{advance_clock, clock_at_phase};
    use psiv_data::EnemyAttackFrame;

    #[test]
    fn attack_frames_require_both_priority_surfaces() {
        let old = r#"{"index":0,"png":"canonical.png","duration":2}"#;
        let error = serde_json::from_str::<EnemyAttackFrame>(old).err().unwrap();
        assert!(error.to_string().contains("low_priority_png"));
        let current = r#"{"index":0,"png":"canonical.png","low_priority_png":"low.png","high_priority_png":"high.png","duration":2}"#;
        let frame = serde_json::from_str::<EnemyAttackFrame>(current).unwrap();
        assert_eq!(frame.low_priority_png, "low.png");
        assert_eq!(frame.high_priority_png, "high.png");
        let missing_high = r#"{"index":0,"low_priority_png":"low.png","duration":2}"#;
        assert!(serde_json::from_str::<EnemyAttackFrame>(missing_high).is_err());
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

#[cfg(test)]
mod replacements {
    use super::*;
    use psiv_data::{EnemyOverlayFrame, EnemyOverlayPiece, EnemyOverlayPlacement};

    fn sheet(a: u8, b: u8, c: u8) -> Sheet {
        let bytes = [a, b, c]
            .into_iter()
            .flat_map(|red| [red, 0, 0, if red == 0 { 0 } else { 255 }])
            .collect();
        Sheet::from_rgba(3, 1, bytes).unwrap()
    }
    fn piece(x: i32, width: i32, durations: [u8; 2]) -> EnemyOverlayPiece {
        EnemyOverlayPiece {
            enabled: true,
            initial_png: Some("initial".into()),
            frames: ["first", "second"]
                .map(|png| EnemyOverlayFrame { png: png.into() })
                .to_vec(),
            durations: durations.to_vec(),
            placements: vec![EnemyOverlayPlacement {
                offset_pixels: [x, 0],
                size_pixels: [width, 1],
            }],
        }
    }
    fn build(pieces: Vec<EnemyOverlayPiece>) -> Result<EnemyBody, String> {
        let source = EnemyOverlayEntry { id: 91, pieces };
        let mut body = EnemyBody::still(sheet(1, 2, 3));
        body.install_overlays(Some(&source), 0, |path| match path {
            "initial" => Ok(sheet(90, 91, 92)),
            "first" => Ok(sheet(10, 11, 12)),
            "second" => Ok(sheet(20, 0, 22)),
            _ => Err("missing test frame".into()),
        })?;
        Ok(body)
    }

    #[test]
    fn battle_enemy_overlays_have_one_runtime_gated_clock() {
        let (_, view) = crate::battle::setup::command_idle_fixture(None);
        let mut bodies = [
            build(vec![piece(0, 1, [1, 2])]).unwrap(),
            build(vec![piece(1, 1, [0, 0])]).unwrap(),
        ];
        for (advance, left, right) in [
            (false, (0, 0), (0, 0)),
            (true, (1, 2), (1, 0)),
            (false, (1, 2), (1, 0)),
            (true, (1, 1), (0, 0)),
            (true, (1, 0), (1, 0)),
            (false, (1, 0), (1, 0)),
            (true, (0, 1), (0, 0)),
        ] {
            let frame = BattleFrame {
                view: Some(view.clone()),
                advance_enemy_overlays: advance,
                ..BattleFrame::default()
            };
            observe_loop(frame, &mut bodies).unwrap();
            assert_eq!(bodies[0].clocks(), [left]);
            assert_eq!(bodies[1].clocks(), [right]);
            assert_eq!(
                bodies[0].picture(),
                &sheet(if left.0 == 0 { 10 } else { 20 }, 2, 3)
            );
        }
        let missing = BattleFrame {
            advance_enemy_overlays: true,
            ..BattleFrame::default()
        };
        assert!(observe_loop(missing, &mut bodies).is_err());
        assert_eq!(bodies[0].clocks(), [(0, 1)]);
        assert_eq!(bodies[1].clocks(), [(0, 0)]);
    }

    #[test]
    fn a_bad_later_overlay_does_not_replace_the_base_or_start_a_clock() {
        let base = sheet(1, 2, 3);
        let mut body = EnemyBody::still(base.clone());
        let source = EnemyOverlayEntry {
            id: 91,
            pieces: vec![piece(0, 2, [1, 2]), piece(2, 2, [1, 2])],
        };
        let error = body
            .install_overlays(Some(&source), 0, |_| Ok(sheet(5, 6, 7)))
            .unwrap_err();
        assert!(error.contains("rectangle"), "{error}");
        assert_eq!(body.picture(), &base);
        assert!(body.clocks().is_empty());
        assert!(!body.advance());
    }

    #[test]
    fn replacements_erase_old_pixels_and_overlapping_pieces_follow_descriptor_order() {
        let mut body = build(vec![piece(0, 2, [0, 0]), piece(1, 1, [0, 2])]).unwrap();
        assert_eq!(body.picture(), &sheet(10, 11, 3));
        assert!(body.advance());
        assert_eq!(body.picture(), &sheet(20, 0, 3));
        assert_eq!(body.clocks(), [(1, 0), (1, 2)]);
        assert!(body.advance());
        // The first piece restored its pixel. The second still erases it.
        assert_eq!(body.picture(), &sheet(10, 0, 3));
        assert_eq!(body.clocks(), [(0, 0), (1, 1)]);
        assert!(body.set_frozen_piece(Some((1, 0))));
        assert_eq!(body.picture(), &sheet(10, 11, 3));
        assert!(!body.set_frozen_piece(Some((1, 0))));
        assert!(body.advance());
        assert_eq!(body.picture(), &sheet(20, 11, 3));
        assert_eq!(body.clocks(), [(1, 0), (0, 1)]);
        assert!(!body.set_frozen_piece(None));
        assert!(body.advance());
        assert_eq!(body.clocks(), [(0, 0), (0, 0)]);
        assert!(body.advance());
        assert_eq!(body.picture(), &sheet(20, 0, 3));
    }

    #[test]
    fn a_freeze_without_a_frame_change_holds_the_timer_and_unknown_poses_use_initial_art() {
        let mut body = build(vec![piece(1, 1, [0, 3])]).unwrap();
        assert!(body.advance());
        assert!(!body.advance());
        assert_eq!(body.clocks(), [(1, 2)]);
        assert!(!body.set_frozen_piece(Some((0, 1))));
        for _ in 0..8 {
            assert!(!body.advance());
        }
        assert_eq!(body.clocks(), [(1, 2)]);
        assert!(body.set_frozen_piece(Some((0, 4))));
        assert_eq!(body.picture(), &sheet(1, 91, 3));
        assert!(!body.set_frozen_piece(None));
        for _ in 0..2 {
            assert!(!body.advance());
        }
        assert!(body.advance());
        assert_eq!(body.picture(), &sheet(1, 0, 3));
    }

    #[test]
    fn broken_descriptors_fail_before_playback_and_unused_ones_do_not_request_art() {
        for (x, w) in [(-1, 1), (3, 1), (0, 0), (0, -1), (1, i32::MAX)] {
            assert!(build(vec![piece(x, w, [1, 1])]).is_err());
        }
        let mut item = piece(1, 1, [1, 1]);
        item.frames[1].png = "nonexistent".into();
        assert!(build(vec![item.clone()]).is_err());
        item.durations.clear();
        assert!(build(vec![item.clone()]).is_err());
        item.enabled = false;
        let mut body = build(vec![item.clone()]).unwrap();
        assert!(!body.animated());
        assert!(!body.advance());
        assert_eq!(body.picture(), &sheet(1, 2, 3));
        item.enabled = true;
        item.placements.clear();
        assert!(!build(vec![item]).unwrap().animated());
    }
}
