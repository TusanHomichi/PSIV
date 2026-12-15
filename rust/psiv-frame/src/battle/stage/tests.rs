mod lifecycle;

use std::cell::RefCell;

use psiv_data::color::cram_rgb;
use psiv_data::{EnemyOverlayEntry, EnemyOverlayFrame, EnemyOverlayPiece, EnemyOverlayPlacement};
use psiv_runtime::{BattleStart, EnemyStatus, FusionPiece, PartyStatus};

use super::*;
use crate::battle::chrome::test_chrome;
use crate::battle::setup::{EnemyPlacement, PartyPlacement};
use crate::battle::vehicle_panel::{PANEL_COLUMNS, PANEL_ROW, PANEL_ROWS};
use crate::battle::{attack::playback, party::test_party, setup::command_idle_fixture};

fn strip(colours: &[u8]) -> Sheet {
    let bytes = colours
        .iter()
        .flat_map(|&r| [r, 0, 0, if r == 0 { 0 } else { 255 }])
        .collect();
    Sheet::from_rgba(colours.len() as i32, 1, bytes).unwrap()
}

fn enemy(fighter: u8) -> Enemy {
    let mut entry = playback::entry();
    entry.origin_pixels = Some([1, -2]); // Cancel the test motion's first offset.
    let sheets = AttackSheets::load(&entry, |path| {
        Ok(match path {
            "1" => strip(&[40, 41, 42, 0]),
            "2" => strip(&[0, 0, 99, 0]),
            _ => strip(&[0; 4]),
        })
    })
    .unwrap();
    let body = EnemyBody::still(strip(&[fighter; 4]));
    Enemy {
        fighter: FighterId::new(fighter).unwrap(),
        id: 42,
        at: [135, 120],
        visible: true,
        body,
        sheets,
        attack: None,
    }
}

#[test]
fn attack_children_straddle_the_party_and_hide_with_their_parent() {
    let mut enemies = [enemy(6), enemy(7)];
    let (_, mut view) = command_idle_fixture(None);
    view.shown = Some(vec![1]);
    let mut party = test_party();
    party.select(&view, &view.fusion, Err).unwrap();
    let row = |enemies: &[Enemy]| {
        let mut target = Surface::default();
        paint_sprites(&mut target, enemies, &party).unwrap();
        std::array::from_fn::<_, 4, _>(|x| target.pixels_mut()[120 * crate::WIDTH + 135 + x][0])
    };
    enemies[0].attack = Some(playback::view());
    // Low over both enemies, party over low, high over party, second
    // body over the first in the last column through two clear texels.
    assert_eq!(row(&enemies), [40, 10, 99, 7]);
    enemies[0].visible = false;
    assert_eq!(row(&enemies), [7, 10, 11, 7]);
    enemies[0].visible = true;
    enemies[0].attack = None;
    enemies[1].visible = false;
    assert_eq!(row(&enemies), [6, 10, 11, 6]);
}

#[test]
fn a_flash_only_tint_preserves_alpha_and_restores_the_original_body() {
    let mut actor = enemy(6);
    actor.body = EnemyBody::still(
        Sheet::from_rgba(2, 1, vec![35, 255, 128, 255, 210, 210, 210, 0]).unwrap(),
    );
    let mut attack = playback::view();
    attack.event.sprite_sheet_proven = false;
    actor.attack = Some(attack);
    let sample = |actor: &Enemy| {
        let mut target = Surface::default();
        paint_sprites(
            &mut target,
            std::slice::from_ref(actor),
            &PartyPlane::default(),
        )
        .unwrap();
        let i = 120 * crate::WIDTH + 135;
        [target.pixels_mut()[i], target.pixels_mut()[i + 1]]
    };
    assert_eq!(sample(&actor), [[35, 224, 112, 255], [0; 4]]);
    actor.attack = None;
    assert_eq!(sample(&actor), [[35, 255, 128, 255], [0; 4]]);
}

#[test]
fn a_record_change_requires_the_new_position_and_preserves_fighter_identity() {
    let (_, mut view) = command_idle_fixture(None);
    let id = FighterId::new(6).unwrap();
    let first = &mut view.enemies[0];
    assert_eq!(first.fighter, 6);
    first.enemy_id = 77;
    first.position = None;
    first.visible = false;
    view.attacks = vec![playback::view()];
    let cue = enemy_cue(&view, id, 42);
    assert_eq!(cue.replacement, None);
    assert_eq!(cue.visible, Some(false));
    assert_eq!(cue.attack, view.attacks.first());
    view.enemies[0].position = Some(16);
    assert_eq!(enemy_cue(&view, id, 42).replacement, Some((77, 16)));
    assert_eq!(enemy_cue(&view, id, 77).replacement, None);
    let other = enemy_cue(&view, FighterId::new(9).unwrap(), 42);
    assert_eq!(
        (other.replacement, other.visible, other.attack),
        (None, None, None)
    );
}

fn solid_sheet(width: i32, height: i32, rgba: [u8; 4]) -> Sheet {
    let bytes = std::iter::repeat_n(rgba, (width * height) as usize)
        .flatten()
        .collect();
    Sheet::from_rgba(width, height, bytes).unwrap()
}

fn cram_rgba(word: u16) -> [u8; 4] {
    let [r, g, b] = cram_rgb(word);
    [r, g, b, 255]
}

const BG0_WORD: u16 = 0x0E00;
const BG1_WORD: u16 = 0x0EE0;
const FRAME0_WORD: u16 = 0x000E;
const FRAME1_WORD: u16 = 0x00E0;
const ON_FOOT_FRAME_RGB: [u8; 3] = [30, 60, 90];
const MOUNTED_FRAME_RGB: [u8; 3] = [200, 100, 50];
const MOUNTED_PANEL_RGB: [u8; 3] = [180, 20, 40];

struct SyntheticPictures {
    sheets: BTreeMap<&'static str, Sheet>,
    lenient: bool,
    diagnostics: RefCell<Vec<String>>,
}

impl SyntheticPictures {
    fn new(lenient: bool) -> Self {
        let sheets = BTreeMap::from([
            ("bg0", solid_sheet(512, 192, cram_rgba(BG0_WORD))),
            ("bg1", solid_sheet(512, 192, cram_rgba(BG1_WORD))),
            ("enemy_base", solid_sheet(16, 8, cram_rgba(FRAME0_WORD))),
            ("enemy_f0", solid_sheet(16, 8, cram_rgba(FRAME0_WORD))),
            ("enemy_f1", solid_sheet(16, 8, cram_rgba(FRAME1_WORD))),
            ("party_idle", solid_sheet(16, 16, [12, 34, 56, 255])),
        ]);
        Self {
            sheets,
            lenient,
            diagnostics: RefCell::new(Vec::new()),
        }
    }
}

impl Source for SyntheticPictures {
    fn sheet(&self, path: &str) -> Result<Sheet, String> {
        self.sheets
            .get(path)
            .cloned()
            .ok_or_else(|| format!("missing synthetic sheet {path}"))
    }

    fn invalid_art(&self, error: String) -> Result<(), String> {
        self.diagnostics.borrow_mut().push(error.clone());
        if self.lenient { Ok(()) } else { Err(error) }
    }
}

fn synthetic_stage() -> Stage {
    let overlay = EnemyOverlayEntry {
        id: 10,
        pieces: vec![EnemyOverlayPiece {
            enabled: true,
            initial_png: Some("enemy_f0".into()),
            frames: vec![
                EnemyOverlayFrame {
                    png: "enemy_f0".into(),
                },
                EnemyOverlayFrame {
                    png: "enemy_f1".into(),
                },
            ],
            durations: vec![1, 1],
            placements: vec![EnemyOverlayPlacement {
                offset_pixels: [0, 0],
                size_pixels: [8, 8],
            }],
        }],
    };
    let art = BattleArt::test_fixture(
        BTreeMap::from([(10, overlay)]),
        BTreeMap::from([(1, [0x0EEE; 15])]),
    );
    let panel = solid_sheet(
        (PANEL_COLUMNS * 8) as i32,
        (PANEL_ROWS * 8) as i32,
        [
            MOUNTED_PANEL_RGB[0],
            MOUNTED_PANEL_RGB[1],
            MOUNTED_PANEL_RGB[2],
            255,
        ],
    );
    Stage {
        art: Some(art),
        chrome: Some(test_chrome(None, ON_FOOT_FRAME_RGB)),
        mounted_chromes: BTreeMap::from([(1, test_chrome(Some(panel), MOUNTED_FRAME_RGB))]),
        commands: Some(CommandTiles::test_icons()),
        encounter: None,
        next_fixture_id: 0,
        draw_revision: 0,
    }
}

fn synthetic_setup(
    background: Option<u8>,
    vehicle_index: Option<u16>,
    phase_ticks: usize,
) -> BattleSetup {
    BattleSetup {
        map_id: 0x17,
        background,
        vehicle_index,
        enemy_animation_phase_ticks: phase_ticks,
        party: vec![PartyPlacement {
            fighter_id: 1,
            character: 0,
            name: "Chaz".into(),
            hp: 25,
            tp: 10,
        }],
        enemies: vec![EnemyPlacement {
            fighter_id: 6,
            enemy_id: 10,
            position: 10,
            name: "SLIME".into(),
        }],
    }
}

fn synthetic_view(enemy_visible: bool) -> BattleView {
    let mut view = BattleView::command_idle(
        vec![PartyStatus {
            fighter: 1,
            name: "Chaz".into(),
            hp: 25,
            max_hp: 25,
            tp: 10,
            status: 0,
        }],
        vec![EnemyStatus {
            fighter: 6,
            name: "SLIME".into(),
            visible: enemy_visible,
            enemy_id: 10,
            position: None,
        }],
    );
    view.menu = None;
    view.opening_name_width = Some(4);
    view
}

fn sample_frame(view: BattleView, advance_enemy_overlays: bool) -> BattleFrame {
    BattleFrame {
        view: Some(view),
        advance_enemy_overlays,
        ..BattleFrame::default()
    }
}

fn pixel(surface: &Surface, x: usize, y: usize) -> [u8; 4] {
    surface.rgba().as_chunks::<4>().0[y * crate::WIDTH + x]
}

#[test]
fn load_handoff_preserves_overlay_phase_and_skips_rebuilding() {
    let assets = SyntheticPictures::new(false);
    let mut stage = synthetic_stage();
    let enemy = FighterId::new(6).unwrap();
    let settled = BattleLoadView::new(BattleStart::Encounter(1), 14, &[enemy]);
    let hidden = BattleLoadView::new(BattleStart::Encounter(1), 14, &[]);

    let started = stage
        .enter_load(&assets, settled, || {
            Ok(synthetic_setup(
                Some(0),
                None,
                settled.enemy_animation_phase_ticks,
            ))
        })
        .unwrap();
    assert!(started);
    assert!(stage.active());
    assert!(stage.loading());
    assert!(stage.view().is_none());
    assert_eq!(stage.overlay_clocks(), [(1, 1)]);
    assert_eq!(stage.enabled_bodies(), Some(1));

    let mut surface = Surface::default();
    stage.draw(&mut surface).unwrap();
    // Enemy 10 at position 10 sits at ((10 - 1) * 8, (15 - 1) * 8) = (72, 112).
    assert_eq!(pixel(&surface, 72, 112), cram_rgba(FRAME1_WORD));

    // A second load frame reuses the prepared stage without rebuilding or
    // advancing the overlay clock.
    let started_again = stage
        .enter_load(&assets, hidden, || {
            panic!("subsequent load frames must not rebuild the stage")
        })
        .unwrap();
    assert!(!started_again);
    assert!(stage.loading());
    assert_eq!(stage.overlay_clocks(), [(1, 1)]);
    assert_eq!(stage.enabled_bodies(), Some(0));
    stage.draw(&mut surface).unwrap();
    assert_eq!(pixel(&surface, 72, 112), cram_rgba(BG0_WORD));

    // Handoff keeps the loaded formation and its seeded clock instead of
    // invoking the direct-start setup builder.
    let fresh = stage
        .start_or_handoff(&assets, settled.start, || {
            panic!("handoff must keep the already-loaded stage")
        })
        .unwrap();
    assert!(!fresh);
    assert!(stage.active());
    assert!(!stage.loading());
    assert_eq!(stage.overlay_clocks(), [(1, 1)]);
    assert!(stage.draw(&mut surface).is_err());
    assert!(surface.rgba().iter().all(|&b| b == 0));

    // First battle loop advances (1, 1) -> (1, 0) (still frame 1); second loop
    // advances (1, 0) -> (0, 1) (frame 0).
    stage
        .observe(&assets, sample_frame(synthetic_view(true), true))
        .unwrap();
    assert_eq!(stage.overlay_clocks(), [(1, 0)]);
    assert_eq!(stage.enabled_bodies(), Some(1));
    stage.draw(&mut surface).unwrap();
    assert_eq!(pixel(&surface, 72, 112), cram_rgba(FRAME1_WORD));

    stage
        .observe(&assets, sample_frame(synthetic_view(true), true))
        .unwrap();
    assert_eq!(stage.overlay_clocks(), [(0, 1)]);
    stage.draw(&mut surface).unwrap();
    assert_eq!(pixel(&surface, 72, 112), cram_rgba(FRAME0_WORD));

    stage
        .observe(&assets, sample_frame(synthetic_view(false), false))
        .unwrap();
    assert_eq!(stage.enabled_bodies(), Some(0));
    stage.draw(&mut surface).unwrap();
    assert_eq!(pixel(&surface, 72, 112), cram_rgba(BG0_WORD));
}

#[test]
fn replacing_a_load_cannot_inherit_another_formations_art() {
    let assets = SyntheticPictures::new(false);
    let mut stage = synthetic_stage();
    let encounter = BattleLoadView::new(BattleStart::Encounter(1), 14, &[]);
    let event = BattleLoadView::new(BattleStart::EventBattle(1), 14, &[]);
    let prepare = || Ok(synthetic_setup(Some(0), None, 1));
    assert!(stage.enter_load(&assets, encounter, prepare).unwrap());
    assert!(stage.enter_load(&assets, event, prepare).unwrap());
    assert!(!stage.enter_load(&assets, event, || unreachable!()).unwrap());
    assert!(
        stage
            .start_or_handoff(&assets, encounter.start, prepare)
            .unwrap()
    );
    assert!(!stage.loading());
    assert!(stage.enter_load(&assets, encounter, prepare).unwrap());
    let missing = || Err("missing replacement".to_owned());
    assert_eq!(
        stage.start_or_handoff(&assets, BattleStart::Encounter(2), missing),
        Err("missing replacement".to_owned())
    );
    assert!(!stage.active());
    assert!(stage.enter_load(&assets, event, prepare).unwrap());
    assert!(stage.enter_load(&assets, encounter, missing).is_err());
    assert!(!stage.active());
}

#[test]
fn repeated_draw_is_identical_and_never_advances_clocks() {
    let assets = SyntheticPictures::new(false);
    let mut stage = synthetic_stage();
    let enemy = FighterId::new(6).unwrap();
    let load = BattleLoadView::new(BattleStart::Encounter(1), 14, &[enemy]);

    stage
        .enter_load(&assets, load, || Ok(synthetic_setup(Some(0), None, 1)))
        .unwrap();
    let (mut first, mut second) = (Surface::default(), Surface::default());
    stage.draw(&mut first).unwrap();
    stage.draw(&mut second).unwrap();
    assert_eq!(first.rgba(), second.rgba());
    assert_eq!(stage.overlay_clocks(), [(1, 1)]);

    assert!(
        !stage
            .start_or_handoff(&assets, load.start, || unreachable!())
            .unwrap()
    );
    stage
        .observe(&assets, sample_frame(synthetic_view(true), false))
        .unwrap();
    stage.draw(&mut first).unwrap();
    stage.draw(&mut second).unwrap();
    assert_eq!(first.rgba(), second.rgba());
    assert_eq!(stage.overlay_clocks(), [(1, 1)]);

    // Observing another non-advancing frame (e.g. upload hold) keeps both
    // clocks and output bytes unchanged.
    stage
        .observe(&assets, sample_frame(synthetic_view(true), false))
        .unwrap();
    stage.draw(&mut second).unwrap();
    assert_eq!(first.rgba(), second.rgba());
    assert_eq!(stage.overlay_clocks(), [(1, 1)]);
}

#[test]
fn rejected_frame_invalidates_view_and_clears_reused_surface() {
    let assets = SyntheticPictures::new(false);
    let mut stage = synthetic_stage();
    stage
        .begin(&assets, &synthetic_setup(Some(0), None, 0))
        .unwrap();
    let mut surface = Surface::default();
    assert!(stage.draw(&mut surface).is_err());

    stage
        .observe(&assets, sample_frame(synthetic_view(true), false))
        .unwrap();
    stage.draw(&mut surface).unwrap();
    assert!(stage.view().is_some());
    assert_eq!(pixel(&surface, 72, 112), cram_rgba(FRAME0_WORD));

    // A frame with no view clears the accepted view and wipes a reused surface.
    assert!(stage.observe(&assets, BattleFrame::default()).is_err());
    assert!(stage.view().is_none());
    assert!(stage.draw(&mut surface).is_err());
    assert!(surface.rgba().iter().all(|&b| b == 0));

    // Recover with a valid frame, then fail on a malformed Fusion cue through
    // `present`: the reused surface must be cleared and no view retained.
    stage
        .present(
            &assets,
            sample_frame(synthetic_view(true), false),
            &mut surface,
        )
        .unwrap();
    assert_eq!(pixel(&surface, 72, 112), cram_rgba(FRAME0_WORD));
    let mut bad_view = synthetic_view(true);
    bad_view.fusion = vec![
        FusionPiece {
            x: 0,
            y: 0,
            frame: 0,
            flipped: false,
        };
        3
    ];
    assert!(
        stage
            .present(&assets, sample_frame(bad_view, false), &mut surface)
            .is_err()
    );
    assert!(stage.view().is_none());
    assert!(surface.rgba().iter().all(|&b| b == 0));
    assert!(stage.draw(&mut surface).is_err());

    // A rejected battle frame immediately after loading also clears loading so
    // `draw` cannot fall back to the stale loader snapshot.
    let enemy = FighterId::new(6).unwrap();
    let load = BattleLoadView::new(BattleStart::Encounter(1), 14, &[enemy]);
    assert!(
        stage
            .enter_load(&assets, load, || {
                Ok(synthetic_setup(
                    Some(0),
                    None,
                    load.enemy_animation_phase_ticks,
                ))
            })
            .unwrap()
    );
    assert!(stage.loading());
    stage.draw(&mut surface).unwrap();
    assert!(stage.observe(&assets, BattleFrame::default()).is_err());
    assert!(!stage.loading());
    assert!(stage.view().is_none());
    assert!(stage.draw(&mut surface).is_err());
    assert!(surface.rgba().iter().all(|&b| b == 0));
}

#[test]
fn reset_drops_encounter_state_and_reuses_presenter_across_mounted_and_on_foot_encounters() {
    let strict = SyntheticPictures::new(false);
    let lenient = SyntheticPictures::new(true);
    let mut stage = synthetic_stage();
    let mut surface = Surface::default();

    // Direct on-foot encounter draws on-foot chrome and party sprite.
    let started = stage
        .start_or_handoff(&strict, BattleStart::Encounter(1), || {
            Ok(synthetic_setup(Some(1), None, 0))
        })
        .unwrap();
    assert!(started);
    stage
        .present(
            &strict,
            sample_frame(synthetic_view(true), false),
            &mut surface,
        )
        .unwrap();
    // Opening name frame of width 4 starts at x = 16 + 4*8 = 48, y = 8.
    assert_eq!(
        pixel(&surface, 48, 8),
        [
            ON_FOOT_FRAME_RGB[0],
            ON_FOOT_FRAME_RGB[1],
            ON_FOOT_FRAME_RGB[2],
            255
        ]
    );
    assert_eq!(pixel(&surface, 0, 0), cram_rgba(BG1_WORD));
    assert_eq!(pixel(&surface, 136, 120), [12, 34, 56, 255]);

    // Reset drops all per-encounter state while keeping reusable pack art.
    stage.reset();
    assert!(!stage.active());
    assert!(!stage.loading());
    assert!(stage.view().is_none());
    assert!(stage.enabled_bodies().is_none());
    assert!(stage.overlay_clocks().is_empty());
    assert!(stage.enemies().next().is_none());
    assert!(stage.draw(&mut surface).is_err());
    assert!(surface.rgba().iter().all(|&b| b == 0));

    // Reuse the same presenter for a mounted encounter: mounted chrome and
    // vehicle panel replace the on-foot chrome and party bodies.
    let started = stage
        .start_or_handoff(&strict, BattleStart::Encounter(1), || {
            Ok(synthetic_setup(Some(0), Some(1), 0))
        })
        .unwrap();
    assert!(started);
    stage
        .present(
            &strict,
            sample_frame(synthetic_view(true), false),
            &mut surface,
        )
        .unwrap();
    assert_eq!(
        pixel(&surface, 48, 8),
        [
            MOUNTED_FRAME_RGB[0],
            MOUNTED_FRAME_RGB[1],
            MOUNTED_FRAME_RGB[2],
            255
        ]
    );
    assert_eq!(
        pixel(&surface, 0, (PANEL_ROW * 8) as usize),
        [
            MOUNTED_PANEL_RGB[0],
            MOUNTED_PANEL_RGB[1],
            MOUNTED_PANEL_RGB[2],
            255
        ]
    );

    // Strict sources refuse a missing background; lenient sources report the
    // diagnostic and fall back provisionally to background 0.
    assert!(
        stage
            .begin(&strict, &synthetic_setup(None, None, 0))
            .is_err()
    );
    assert!(!stage.active());
    stage
        .begin(&lenient, &synthetic_setup(None, None, 0))
        .unwrap();
    assert_eq!(lenient.diagnostics.borrow().len(), 1);
    stage
        .present(
            &lenient,
            sample_frame(synthetic_view(true), false),
            &mut surface,
        )
        .unwrap();
    assert_eq!(pixel(&surface, 0, 0), cram_rgba(BG0_WORD));
}
