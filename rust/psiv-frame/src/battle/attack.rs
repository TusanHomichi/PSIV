//! Enemy attack art and absolute runtime age. The runtime has already
//! dispatched the object and decided the beat's lifetime. Each mapping
//! has separate sprite priorities on either side of the party plane.
use crate::surface::Sheet;
use psiv_data::EnemyAttackArtEntry;
use psiv_runtime::AttackView;

/// A pair is indivisible. A high-priority surface containing only
/// transparent pixels still belongs to this same mapping.
pub struct Priorities<T> {
    pub low: T,
    pub high: T,
}

/// The movement track and its ordered pictures. Texture uploads can
/// change the representation without reinterpreting the pack.
pub struct AttackSheets<T> {
    frames: Vec<Priorities<T>>,
    origin: [i32; 2],
    initial: [i32; 2],
    step: [i32; 2],
    limit: Option<[i32; 2]>,
}

impl AttackSheets<Sheet> {
    pub(super) fn load(
        entry: &EnemyAttackArtEntry,
        mut decode: impl FnMut(&str) -> Result<Sheet, String>,
    ) -> Result<Option<Self>, String> {
        if entry.status != "exact" || entry.frames.is_empty() {
            return Ok(None);
        }
        let origin = entry
            .origin_pixels
            .ok_or("attack art has no canvas origin")?;
        let mut frames = Vec::with_capacity(entry.frames.len());
        for (index, frame) in entry.frames.iter().enumerate() {
            if frame.index != index || frame.duration == 0 {
                return Err("attack frame index/timing is malformed".into());
            }
            frames.push(Priorities {
                low: decode(&frame.low_priority_png)?,
                high: decode(&frame.high_priority_png)?,
            });
        }
        let movement = &entry.movement;
        let runtime = &movement.runtime;
        Ok(Some(Self {
            frames,
            origin,
            initial: if movement.status == "exact" {
                runtime.initial_offset_pixels
            } else {
                [0, 0]
            },
            step: runtime.step_pixels,
            limit: runtime.limit_offset_pixels,
        }))
    }
}

impl<T> AttackSheets<T> {
    pub fn try_map<U>(self, mut convert: impl FnMut(T) -> Option<U>) -> Option<AttackSheets<U>> {
        let frames = self
            .frames
            .into_iter()
            .map(|frame| {
                Some(Priorities {
                    low: convert(frame.low)?,
                    high: convert(frame.high)?,
                })
            })
            .collect::<Option<_>>()?;
        Some(AttackSheets {
            frames,
            origin: self.origin,
            initial: self.initial,
            step: self.step,
            limit: self.limit,
        })
    }
}

/// A sheet is anchored to the body's top left. The explicitly deferred
/// attack path tints the body without allocating any sprite children.
pub enum Attack<'a, T> {
    Sheet {
        pictures: &'a Priorities<T>,
        position: [i32; 2],
    },
    Flash([u8; 4]),
}

/// Select an attack by its current age. No mutable playback clock, and
/// a repeated read of the same view cannot restart the object.
#[must_use]
pub fn sample<'a, T>(
    view: &AttackView,
    sheets: Option<&'a AttackSheets<T>>,
) -> Option<Attack<'a, T>> {
    let event = &view.event;
    if !event.flash_timing_proven || event.total_frames.unwrap_or(0) == 0 {
        return None;
    }
    if event.sprite_sheet_proven
        && let Some(sheets) = sheets
        && let Some(count) = event.frame_count.filter(|&n| n > 0).map(usize::from)
        && count == sheets.frames.len()
        && let Some(index) = mapping(view, count)
    {
        let offset = motion_offset(view.elapsed, sheets.initial, sheets.step, sheets.limit);
        return Some(Attack::Sheet {
            pictures: &sheets.frames[index],
            position: std::array::from_fn(|i| sheets.origin[i] + offset[i]),
        });
    }
    Some(Attack::Flash([255, 224, 224, 255]))
}

fn mapping(view: &AttackView, count: usize) -> Option<usize> {
    if let Some(times) = view.event.frame_durations.as_deref() {
        (times.len() == count && !times.contains(&0)).then(|| frame_index(view.elapsed, times))
    } else {
        let duration = view.event.frame_duration.filter(|&n| n > 0)?;
        Some((usize::from(view.elapsed) / usize::from(duration)).min(count - 1))
    }
}

fn frame_index(elapsed: u16, durations: &[u8]) -> usize {
    if durations.len() <= 1 {
        return 0;
    }
    let mut start = 0usize;
    for (index, duration) in durations.iter().enumerate() {
        let end = start + usize::from((*duration).max(1));
        if usize::from(elapsed) < end {
            return index;
        }
        start = end;
    }
    durations.len() - 1
}

fn motion_offset(
    elapsed: u16,
    initial: [i32; 2],
    step: [i32; 2],
    limit: Option<[i32; 2]>,
) -> [i32; 2] {
    std::array::from_fn(|i| {
        let p = initial[i] + step[i] * i32::from(elapsed);
        match limit {
            Some(end) if step[i] > 0 => p.min(end[i]),
            Some(end) if step[i] < 0 => p.max(end[i]),
            _ => p,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::{frame_index, motion_offset};

    #[test]
    fn zoran_frame_clock_is_deterministic() {
        let frames: Vec<_> = (0..8)
            .map(|elapsed| frame_index(elapsed, &[2; 8]))
            .collect();
        assert_eq!(frames, vec![0, 0, 1, 1, 2, 2, 3, 3]);
    }

    #[test]
    fn variable_retail_durations_select_cumulative_frames() {
        let durations = [4, 3, 4];
        let frames: Vec<_> = (0..11)
            .map(|elapsed| frame_index(elapsed, &durations))
            .collect();
        assert_eq!(frames, vec![0, 0, 0, 0, 1, 1, 1, 2, 2, 2, 2]);
    }

    #[test]
    fn twin_arms_motion_clamps_at_the_retail_terminal_y() {
        let positions: Vec<_> = (0..8)
            .map(|elapsed| motion_offset(elapsed, [0, -184], [0, 64], Some([0, 8]))[1])
            .collect();
        assert_eq!(positions, vec![-184, -120, -56, 8, 8, 8, 8, 8]);
    }
}

#[cfg(test)]
pub(super) mod playback {
    use super::*;
    use psiv_data::{EnemyAttackFrame, EnemyAttackMovement, EnemyAttackRuntimeMotion};
    use psiv_runtime::BattleAnimationEvent;

    pub(in super::super) fn view() -> AttackView {
        AttackView {
            id: 17,
            elapsed: 0,
            target_x: None,
            frozen_overlay: None,
            event: BattleAnimationEvent {
                event_index: 0,
                actor: psiv_core::battle::FighterId::new(6).unwrap(),
                enemy_id: 42,
                sfx_id: 0,
                frame_duration: Some(2),
                frame_count: Some(2),
                total_frames: Some(5),
                frame_durations: Some(vec![3, 2]),
                movement_proven: true,
                sprite_sheet_proven: true,
                flash_timing_proven: true,
            },
        }
    }

    pub(in super::super) fn entry() -> EnemyAttackArtEntry {
        EnemyAttackArtEntry {
            id: 42,
            status: "exact".into(),
            palette_line: None,
            palette_overrides: Default::default(),
            origin_pixels: Some([10, 20]),
            movement: EnemyAttackMovement {
                status: "exact".into(),
                runtime: EnemyAttackRuntimeMotion {
                    kind: "synthetic".into(),
                    initial_offset_pixels: [-1, 2],
                    step_pixels: [2, -3],
                    limit_offset_pixels: Some([4, -5]),
                },
            },
            frames: vec![
                EnemyAttackFrame {
                    index: 0,
                    low_priority_png: "1".into(),
                    high_priority_png: "2".into(),
                    duration: 3,
                },
                EnemyAttackFrame {
                    index: 1,
                    low_priority_png: "3".into(),
                    high_priority_png: "4".into(),
                    duration: 2,
                },
            ],
        }
    }
    fn decode(path: &str) -> Result<Sheet, String> {
        let value = path.parse::<u8>().map_err(|e| e.to_string())?;
        Ok(Sheet::from_rgba(1, 1, vec![value, 0, 0, 255]).unwrap())
    }

    fn loaded() -> AttackSheets<u8> {
        AttackSheets::load(&entry(), decode)
            .unwrap()
            .unwrap()
            .try_map(|frame| Some(frame.rgba()[0]))
            .unwrap()
    }

    #[test]
    fn both_priorities_follow_absolute_age_and_the_track_clamps_each_axis() {
        let sheets = loaded();
        let mut v = view();
        let show = |v: &AttackView| match sample(v, Some(&sheets)).unwrap() {
            Attack::Sheet { pictures, position } => (pictures.low, pictures.high, position),
            Attack::Flash(_) => panic!("missing priority sheets"),
        };
        for (elapsed, expected) in [
            (0, (1, 2, [9, 22])),
            (2, (1, 2, [13, 16])),
            (3, (3, 4, [14, 15])),
            (4, (3, 4, [14, 15])),
            (1, (1, 2, [11, 19])),
        ] {
            v.elapsed = elapsed;
            assert_eq!(show(&v), expected);
            assert_eq!(show(&v), expected);
        }
        v.elapsed = 2;
        v.event.frame_durations = None;
        assert_eq!(show(&v), (3, 4, [13, 16]));
    }

    #[test]
    fn a_flash_needs_proven_timing_and_a_sheet_also_needs_matching_art() {
        let sheets = loaded();
        let flash = |v: &AttackView| {
            assert!(matches!(
                sample(v, Some(&sheets)),
                Some(Attack::Flash([255, 224, 224, 255]))
            ))
        };
        assert!(matches!(
            sample::<u8>(&view(), None),
            Some(Attack::Flash(_))
        ));
        let mut v = view();
        v.event.sprite_sheet_proven = false;
        flash(&v);
        v = view();
        v.event.frame_count = Some(1);
        flash(&v);
        for durations in [vec![1, 0], vec![], vec![3, 2, 1]] {
            v = view();
            v.event.frame_durations = Some(durations);
            flash(&v);
        }
        v.event.frame_durations = None;
        v.event.frame_duration = None;
        flash(&v);
        v = view();
        v.event.flash_timing_proven = false;
        assert!(sample(&v, Some(&sheets)).is_none());
        for lifetime in [None, Some(0)] {
            v = view();
            v.event.total_frames = lifetime;
            assert!(sample(&v, Some(&sheets)).is_none());
        }
    }

    #[test]
    fn incomplete_or_malformed_art_cannot_supply_a_partial_priority_pair() {
        let mut spec = entry();
        spec.status = "partial".into();
        assert!(
            AttackSheets::load(&spec, |_| panic!("partial art should not decode"))
                .unwrap()
                .is_none()
        );
        for change in 0..4 {
            let mut spec = entry();
            match change {
                0 => spec.frames[1].high_priority_png.clear(),
                1 => spec.origin_pixels = None,
                2 => spec.frames[1].duration = 0,
                _ => spec.frames[1].index = 0,
            }
            assert!(AttackSheets::load(&spec, decode).is_err());
        }
        let sheets = loaded();
        assert!(
            sheets
                .try_map(|value| (value != 4).then_some(value))
                .is_none()
        );
    }
}
