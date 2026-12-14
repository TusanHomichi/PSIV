//! The real runtime drives the two entry paths. Only the expected pixels
//! come from the emulator, after verifying the file and its RGB24 receipt.
//! These are the loading frames from certify's tapes 45 and 07.

#[path = "support/reference.rs"]
mod reference;

use psiv_compare::{first_mismatch, region_rmse};
use psiv_core::StepFrames;
use psiv_data::{BattleFiles, GameData, PackOverlay};
use psiv_frame::{
    Rect,
    battle::{art::BattleArt, loading::Loading, setup::BattleSetup, stage::Stage},
    surface::Surface,
};
use psiv_runtime::{BattleStart, Pad, RetailPace, encounter_entry_fixture, scene_fixture};

struct Pin {
    tick: u32,
    frame: u64,
    folder: &'static str,
    sha: &'static str,
    rgb: &'static str,
}

const EVENT: &[Pin] = &[
    Pin {
        tick: 571,
        frame: 7857,
        folder: "event-battle-entry",
        sha: "bc52c0c9edd58cefa3c17816ed999c5547513595e95883f4f07ee1a9bab483cb",
        rgb: "69f1942b0031a8de312aa80882763aed339e44c8177ce48a2313d02ac5e43ecd",
    },
    Pin {
        tick: 573,
        frame: 7859,
        folder: "event-battle-entry",
        sha: "b41153eced26db30461f1db7f8b027e4559f91c4ad5c70334d1c4935661d9a72",
        rgb: "91bfa8f0bf4f94749a2e3af3e366e441392d5b85ccd50d64a565626169283eec",
    },
    Pin {
        tick: 577,
        frame: 7863,
        folder: "event-battle-sweep",
        sha: "8cdf0748f98b37d5e19cadb7749da9f9e9c980fa2b73f80a09276ec668b62730",
        rgb: "f10110c13160a0b2b86a1c3a7d25932a15f4e8171e2e6db1d68540ffc36a2d25",
    },
    Pin {
        tick: 584,
        frame: 7870,
        folder: "event-battle-sweep",
        sha: "e2007010945afd6b24948e3289dd2f0933ba026c9a5a9b074f4035b812e65c56",
        rgb: "b4b0db5d1663d577b610524384e11ae72a0c27990efa8408fa2f8aa319f85a32",
    },
    Pin {
        tick: 587,
        frame: 7873,
        folder: "event-battle-sweep",
        sha: "e2007010945afd6b24948e3289dd2f0933ba026c9a5a9b074f4035b812e65c56",
        rgb: "b4b0db5d1663d577b610524384e11ae72a0c27990efa8408fa2f8aa319f85a32",
    },
];

const ENCOUNTER: &[Pin] = &[
    Pin {
        tick: 74,
        frame: 24822,
        folder: "encounter-entry",
        sha: "bc52c0c9edd58cefa3c17816ed999c5547513595e95883f4f07ee1a9bab483cb",
        rgb: "69f1942b0031a8de312aa80882763aed339e44c8177ce48a2313d02ac5e43ecd",
    },
    Pin {
        tick: 76,
        frame: 24824,
        folder: "encounter-entry",
        sha: "b41153eced26db30461f1db7f8b027e4559f91c4ad5c70334d1c4935661d9a72",
        rgb: "91bfa8f0bf4f94749a2e3af3e366e441392d5b85ccd50d64a565626169283eec",
    },
];

#[test]
fn the_scene_battle_draws_the_fade_uploads_and_settled_planes() {
    check(BattleStart::EventBattle(7), EVENT);
}

#[test]
fn the_encounter_draws_the_first_two_visible_palette_levels() {
    check(BattleStart::Encounter(0x8a), ENCOUNTER);
}

fn check(expected: BattleStart, pins: &[Pin]) {
    let event = matches!(expected, BattleStart::EventBattle(_));
    let Some(pack) = psiv_testkit::runtime_pack("manifest.json") else {
        eprintln!("no local pack, skipping the battle entry comparison");
        return;
    };
    let assets = PackOverlay::base(&pack);
    let files = BattleFiles::load_overlay(&assets).unwrap();
    let data = GameData::load(&pack).unwrap();
    let set = data.dialogue().unwrap();
    let art = BattleArt::load(&assets).unwrap();
    let mut presenter = Stage::load(&assets, &set).unwrap();
    let mut session = if event {
        scene_fixture(data, 0x7d, StepFrames::default())
            .unwrap()
            .unwrap()
    } else {
        encounter_entry_fixture(data, StepFrames::default()).unwrap()
    };
    session.enable_battles(&files).unwrap();
    let mut pace = RetailPace::default();
    let mut pictures = None;
    let mut surface = Surface::default();
    let mut client = Surface::default();
    let mut compared = 0;
    let mut seen = 0;
    let mut previous = None;
    // The screenshot at the start of tick t shows t-1 completed iterations.
    for step in 1..pins.last().unwrap().tick {
        if step == 30 {
            if event {
                assert!(session.debug_start_event(0x7d));
            } else {
                session.debug_encounter_entry(0x8a);
            }
        }
        if event {
            pace.field_frame(&mut session);
        } else {
            session.frame(Pad::NEUTRAL);
        }
        let tick = step + 1;
        let view = session.runtime().battle_load_view();
        let prior = std::mem::replace(&mut previous, view);
        if let Some(view) = view {
            assert_eq!(view.start, expected);
            let first_load = pictures.is_none();
            let direct = pictures.get_or_insert_with(|| {
                let setup = BattleSetup::from_load(&files, session.runtime(), view).unwrap();
                assert_eq!(
                    setup.enemy_animation_phase_ticks,
                    view.enemy_animation_phase_ticks
                );
                Loading::prepare(&assets, &art, &setup).unwrap()
            });
            direct.draw(view, &mut surface);
            // The shared presenter reuses the already-loaded bodies. Keep the
            // direct loader independent of party and attack art, and check both
            // paths even on the intermediate rows between reference frames.
            let started = presenter
                .enter_load(&assets, view, || {
                    BattleSetup::from_load(&files, session.runtime(), view)
                })
                .unwrap();
            assert_eq!(started, first_load);
            presenter.draw(&mut client).unwrap();
            assert!(
                surface.rgba() == client.rgba(),
                "prepared stage at tick {tick}"
            );
        }
        let Some(pin) = pins.iter().find(|p| p.tick == tick) else {
            continue;
        };
        let view = view.unwrap_or_else(|| panic!("no battle load at tick {tick}"));
        seen += 1;
        let path = format!(
            "build/certify/oracle/{}/frame_{}.png",
            pin.folder, pin.frame
        );
        let Some(bytes) = reference::pinned(&path, pin.sha) else {
            continue;
        };
        let oracle = reference::verify(&bytes, pin.frame, pin.rgb);
        let rect = Rect::new(0, 0, 320, 224);
        let region = reference::region(rect);
        let layer = surface.layer();
        layer.covered(rect).unwrap();
        let drawn = reference::rgb(&layer);
        assert_eq!(
            first_mismatch(&drawn, &oracle, region).unwrap(),
            None,
            "frame {} tick {tick}, {view:?}",
            pin.frame
        );
        assert_eq!(region_rmse(&drawn, &oracle, region).unwrap(), 0.0);
        // An edge pixel is included even where certify uses an inset.
        let mut changed = drawn;
        *changed.pixels.last_mut().unwrap() ^= 1;
        let difference = first_mismatch(&changed, &oracle, region).unwrap().unwrap();
        assert_eq!((difference.x, difference.y), (319, 223));

        let differs = |wrong, reason| {
            let mut other = Surface::default();
            pictures.as_ref().unwrap().draw(wrong, &mut other);
            let image = reference::rgb(&other.layer());
            assert!(
                first_mismatch(&image, &oracle, region).unwrap().is_some(),
                "frame {} survived {reason}",
                pin.frame
            );
        };
        // At uploads 1 and 3 the target colours still rise to almost
        // white. Substitute the preceding palette without moving a row.
        if view.foreground_rows <= 3 {
            let mut earlier = prior.unwrap();
            earlier.foreground_rows = view.foreground_rows;
            earlier.background_first_row = view.background_first_row;
            earlier.foreground_y = view.foreground_y;
            earlier.background_y = view.background_y;
            assert_eq!(earlier.visible_enemies, view.visible_enemies);
            differs(earlier, "the previous palette");
        }
        if pin.frame == 7863 {
            let mut wrong = view;
            wrong.background_y += 1;
            differs(wrong, "plane B one pixel late");
            let mut wrong = view;
            wrong.foreground_y -= 1;
            differs(wrong, "plane A one pixel late");
            // The first missing B row is indistinguishable from the
            // backdrop during the fade. The next one has five visible pixels.
            let mut wrong = view;
            wrong.background_first_row += 2;
            differs(wrong, "two missing background uploads");
            let mut wrong = view;
            wrong.foreground_rows -= 1;
            differs(wrong, "a missing foreground upload");
            let mut wrong = view;
            wrong.visible_enemies.fill(false);
            differs(wrong, "omitting the body");
        }
        if pin.frame == 7870 {
            // At full colour a single missing B row covers 320 by 16.
            let mut wrong = view;
            wrong.background_first_row += 1;
            differs(wrong, "a missing background upload");
        }
        eprintln!("matched frame {} at tick {tick} over 320x224", pin.frame);
        compared += 1;
    }
    assert_eq!(seen, pins.len());
    eprintln!(
        "compared {compared}/{} local battle entry frames",
        pins.len()
    );
}
