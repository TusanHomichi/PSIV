//! The middle battle plane. The party and the two Fusion pieces share
//! this priority, above low attack ink and below high attack ink.
//! See `docs/battle/BATTLE_GEOMETRY.md`, §3, for the fighter pivots.

use psiv_core::battle::{FighterId, Side};
use psiv_runtime::BattleView;

use super::art::{BattleArt, FusionFrame, Pictures};
use super::geometry::{BATTLE_CELL_PIXELS, PARTY_COLUMNS, PARTY_ROW_Y};
use super::setup::{BattleSetup, PartyPlacement};
use crate::surface::{Sheet, Surface};

struct Body {
    fighter: FighterId,
    idle: Sheet,
    attack: Option<Sheet>,
}

impl Body {
    fn load(
        art: &BattleArt,
        assets: &impl Pictures,
        member: &PartyPlacement,
    ) -> Result<Self, String> {
        let fighter = FighterId::new(member.fighter_id)
            .filter(|f| f.side() == Side::Party)
            .ok_or_else(|| format!("invalid party fighter {}", member.fighter_id))?;
        let path = art
            .character_path(member.character, 0)
            .ok_or_else(|| format!("no idle pose for character {}", member.character))?;
        let idle = assets.sheet(path)?;
        let attack = match art
            .character_path(member.character, 1)
            .map(|p| assets.sheet(p))
            .transpose()
        {
            Ok(picture) => picture,
            Err(error) => {
                // As in the bridge, an unavailable optional pose leaves
                // the idle body in place. Comparisons require declared art.
                assets.missing_actor(error)?;
                None
            }
        };
        Ok(Self {
            fighter,
            idle,
            attack,
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Draw {
    Party {
        index: usize,
        attack: bool,
        x: i32,
    },
    Fusion {
        frame: usize,
        at: [i32; 2],
        mirrored: bool,
    },
}

/// Static party pictures, lazily decoded Fusion art and the current
/// visible bodies. The client's upload changes only when these cues do.
#[derive(Default)]
pub struct PartyPlane {
    bodies: Vec<Body>,
    fusion: Option<Vec<FusionFrame>>,
    shown: Vec<Draw>,
}

impl PartyPlane {
    /// The machine's panel replaces all party sprites in mounted battles
    /// (`loc_740E`). On foot, formation order also breaks overlap ties.
    pub fn load(
        art: &BattleArt,
        assets: &impl Pictures,
        setup: &BattleSetup,
    ) -> Result<Self, String> {
        let mut plane = Self::default();
        if setup.vehicle_index.is_none() {
            for member in &setup.party {
                match Body::load(art, assets, member) {
                    Ok(body) => plane.bodies.push(body),
                    Err(error) => assets.missing_actor(error)?,
                }
            }
        }
        Ok(plane)
    }

    /// Take one absolute view. Fusion pictures are loaded only for a
    /// battle that shows them. There is no timer to advance on a draw.
    pub fn observe(
        &mut self,
        view: &BattleView,
        art: &BattleArt,
        assets: &impl Pictures,
    ) -> Result<bool, String> {
        if self.fusion.is_none() && !view.fusion.is_empty() {
            match art.fusion_frames(assets) {
                Ok(frames) => self.fusion = Some(frames),
                Err(error) => {
                    // The client used to skip just Fusion when a mod
                    // supplied a bad image. Party poses must still update.
                    assets.missing_actor(error)?;
                    return self.select(view, &[], Err);
                }
            }
        }
        self.select(view, &view.fusion, |error| assets.missing_actor(error))
    }

    pub(super) fn select(
        &mut self,
        view: &BattleView,
        pieces: &[psiv_runtime::FusionPiece],
        mut missing: impl FnMut(String) -> Result<(), String>,
    ) -> Result<bool, String> {
        let mut next = Vec::with_capacity(self.bodies.len() + pieces.len().min(2));
        // Battle_OpenCharComd clears the party rows and draws one body.
        // Each then returns as its owner acts (ps4.asm:2099-2101).
        for (index, body) in self.bodies.iter().enumerate() {
            let id = body.fighter;
            if view
                .shown
                .as_ref()
                .is_some_and(|shown| !shown.contains(&id.get()))
            {
                continue;
            }
            // An attack moves the target's centre. A later object in the
            // same view can overwrite that pivot. The canvas is six cells.
            let x = view
                .attacks
                .iter()
                .rev()
                .filter_map(|a| a.target_x)
                .find(|(target, _)| *target == id)
                .map_or_else(
                    || PARTY_COLUMNS[id.slot()] * BATTLE_CELL_PIXELS,
                    |(_, pivot)| i32::from(pivot) - 3 * BATTLE_CELL_PIXELS,
                );
            next.push(Draw::Party {
                index,
                attack: body.attack.is_some() && view.poses.contains(&id),
                x,
            });
        }
        // The two slugs mirror both the picture and its origin around
        // their separate anchors (BattleView::fusion).
        if pieces.len() > 2 {
            missing("more than two Fusion pieces".into())?;
        }
        for piece in pieces.iter().take(2) {
            let frame = usize::from(piece.frame);
            let Some(image) = self.fusion.as_ref().and_then(|frames| frames.get(frame)) else {
                missing(format!("missing Fusion frame {frame}"))?;
                continue;
            };
            let [x, y] = image.origin;
            let x = if piece.flipped {
                -i64::from(x) - i64::from(image.size[0])
            } else {
                i64::from(x)
            };
            let left = i32::try_from(x + i64::from(piece.x)).map_err(|_| "Fusion x overflow")?;
            let top = y
                .checked_add(i32::from(piece.y))
                .ok_or("Fusion y overflow")?;
            next.push(Draw::Fusion {
                frame,
                at: [left, top],
                mirrored: piece.flipped,
            });
        }
        if self.shown == next {
            return Ok(false);
        }
        self.shown = next;
        Ok(true)
    }

    /// Paint over the lower battle planes. For an independent transparent
    /// upload, clear the target first.
    pub fn paint(&self, screen: &mut Surface) {
        for draw in &self.shown {
            match *draw {
                Draw::Party { index, attack, x } => {
                    let body = &self.bodies[index];
                    let sheet = if attack {
                        body.attack.as_ref().expect("selected attack pose")
                    } else {
                        &body.idle
                    };
                    screen.sprite(sheet, [x, PARTY_ROW_Y], false, None);
                }
                Draw::Fusion {
                    frame,
                    at,
                    mirrored,
                } => {
                    let frames = self.fusion.as_ref().expect("selected Fusion picture");
                    screen.sprite(&frames[frame].picture, at, mirrored, None);
                }
            }
        }
    }
}

#[cfg(test)]
pub(super) fn test_party() -> PartyPlane {
    let sheet = |r| Sheet::from_rgba(2, 1, vec![r, 0, 0, 255, r + 1, 0, 0, 255]).unwrap();
    let body = |id, red| Body {
        fighter: FighterId::new(id).unwrap(),
        idle: sheet(red),
        attack: (id != 5).then(|| sheet(red + 10)),
    };
    PartyPlane {
        bodies: vec![body(2, 20), body(1, 10), body(5, 50)],
        fusion: Some(vec![FusionFrame {
            picture: sheet(70),
            origin: [2, -1],
            size: [2, 1],
        }]),
        shown: vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::{attack::playback, setup::command_idle_fixture};
    use psiv_runtime::FusionPiece;

    fn row(plane: &PartyPlane) -> Vec<(usize, u8)> {
        let mut target = Surface::default();
        plane.paint(&mut target);
        target
            .rgba()
            .as_chunks::<4>()
            .0
            .iter()
            .enumerate()
            .filter(|(_, p)| p[3] != 0)
            .map(|(i, p)| {
                assert_eq!(i / crate::WIDTH, 120);
                (i % crate::WIDTH, p[0])
            })
            .collect()
    }

    #[test]
    fn formation_columns_visibility_and_optional_pose_follow_the_snapshot() {
        let mut plane = test_party();
        let (_, mut view) = command_idle_fixture(None);
        assert!(plane.select(&view, &view.fusion, Err).unwrap());
        let initial = row(&plane);
        assert_eq!(
            initial,
            [
                (88, 20),
                (89, 21),
                (136, 10),
                (137, 11),
                (232, 50),
                (233, 51)
            ]
        );
        assert!(!plane.select(&view, &view.fusion, Err).unwrap());
        view.shown = Some(vec![1, 5]);
        view.poses = [1, 2, 5].map(|i| FighterId::new(i).unwrap()).into();
        assert!(plane.select(&view, &view.fusion, Err).unwrap());
        assert_eq!(row(&plane), [(136, 20), (137, 21), (232, 50), (233, 51)]);
        view.shown = Some(vec![]);
        assert!(plane.select(&view, &view.fusion, Err).unwrap());
        assert!(row(&plane).is_empty());
        view.shown = None;
        view.poses.clear();
        plane.select(&view, &view.fusion, Err).unwrap();
        assert_eq!(row(&plane), initial);
    }

    #[test]
    fn last_pivot_wins_until_the_attack_releases_the_target() {
        let mut plane = test_party();
        let (_, mut view) = command_idle_fixture(None);
        let hit = |id, pivot| {
            let mut attack = playback::view();
            attack.target_x = Some((FighterId::new(id).unwrap(), pivot));
            attack
        };
        view.shown = Some(vec![1, 2]);
        view.attacks = vec![hit(1, 120), hit(1, 23), hit(2, 343)];
        plane.select(&view, &view.fusion, Err).unwrap();
        assert_eq!(row(&plane), [(0, 11), (319, 20)]);
        view.attacks.clear();
        plane.select(&view, &view.fusion, Err).unwrap();
        assert_eq!(row(&plane), [(88, 20), (89, 21), (136, 10), (137, 11)]);
    }

    #[test]
    fn a_bad_fusion_piece_cannot_leave_the_previous_pose_on_screen() {
        let mut plane = test_party();
        let (_, mut view) = command_idle_fixture(None);
        view.shown = Some(vec![1]);
        let slug = FusionPiece {
            frame: 0,
            x: 138,
            y: 121,
            flipped: false,
        };
        view.fusion = vec![slug];
        plane.select(&view, &view.fusion, Err).unwrap();
        assert_eq!(row(&plane), [(136, 10), (137, 11), (140, 70), (141, 71)]);

        view.shown = Some(vec![2]);
        view.fusion = vec![
            FusionPiece { frame: 1, ..slug },
            FusionPiece { x: 150, ..slug },
        ];
        assert!(plane.select(&view, &view.fusion, Err).is_err());
        let mut errors = Vec::new();
        assert!(
            plane
                .select(&view, &view.fusion, |error| {
                    errors.push(error);
                    Ok(())
                })
                .unwrap()
        );
        assert_eq!(errors, ["missing Fusion frame 1"]);
        assert_eq!(row(&plane), [(88, 20), (89, 21), (152, 70), (153, 71)]);
    }

    #[test]
    fn fusion_mirrors_the_origin_and_pixels_above_the_party() {
        let mut plane = test_party();
        let (_, mut view) = command_idle_fixture(None);
        view.shown = Some(vec![1]);
        let slug = FusionPiece {
            frame: 0,
            x: 136,
            y: 121,
            flipped: false,
        };
        view.fusion = vec![
            slug,
            FusionPiece {
                x: 140,
                flipped: true,
                ..slug
            },
        ];
        plane.select(&view, &view.fusion, Err).unwrap();
        assert_eq!(row(&plane), [(136, 71), (137, 70), (138, 70), (139, 71)]);
        view.fusion.push(slug);
        assert!(plane.select(&view, &view.fusion, Err).is_err());
        view.fusion = vec![FusionPiece { frame: 1, ..slug }];
        assert!(plane.select(&view, &view.fusion, Err).is_err());
        view.fusion.clear();
        plane.select(&view, &view.fusion, Err).unwrap();
        assert_eq!(row(&plane), [(136, 10), (137, 11)]);
    }
}
