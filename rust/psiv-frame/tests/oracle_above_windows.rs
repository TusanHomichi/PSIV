//! Optional oracle checks for the seven `CoverPlane::AboveWindows` certified
//! pairs (`tools/certify.py`, TAPE_45 and TAPE_07) through `FieldAnimation` +
//! `Renderer::render_field`, without Godot or a display (#886):
//!
//! - `event-battle-band-first` (tick 515, frame 7801, `[0, 104, 320, 16]`)
//! - `event-battle-portrait-covered` (tick 519, frame 7805, `[0, 72, 320, 80]`)
//! - `event-battle-window-covered` (tick 526, frame 7812, `[0, 16, 320, 192]`)
//! - `event-battle-white-first` (tick 528, frame 7814, full 320x224)
//! - `event-battle-white-hold` (tick 554, frame 7840, full 320x224)
//! - `encounter-white-first` (tick 46, frame 24794, full 320x224)
//! - `encounter-white-hold` (tick 62, frame 24810, full 320x224)
//!
//! Nothing here reads a Godot capture or takes pixels from an oracle frame as
//! input. Local ROM-derived packs and oracle frames are optional: when absent
//! the check skips, and when present with mismatched PNG SHA-256 bytes it fails.

use psiv_compare::{Mismatch, Region, Rgb, first_mismatch, read_rgb, region_rmse};
use psiv_core::StepFrames;
use psiv_data::color::cram_rgb;
use psiv_data::{BattleFiles, GameData, PackOverlay};
use psiv_frame::animation::FieldAnimation;
use psiv_frame::scene::SceneVisuals;
use psiv_frame::software::{Renderer, Unsupported};
use psiv_frame::{Frame, HEIGHT, Rect, WIDTH};
use psiv_runtime::{Pad, RetailPace, encounter_entry_fixture, scene_fixture};

const FULL: Rect = Rect::new(0, 0, WIDTH as i32, HEIGHT as i32);
const PORTRAIT: Rect = Rect::new(40, 104, 48, 48);
const WINDOW: Rect = Rect::new(24, 160, 272, 48);
fn white() -> [u8; 3] {
    cram_rgb(0x0EEE)
}

struct PairPin {
    name: &'static str,
    tick: u32,
    frame: u64,
    path: &'static str,
    sha: &'static str,
    rect: Rect,
}

const EVENT_PAIRS: &[PairPin] = &[
    PairPin {
        name: "event-battle-band-first",
        tick: 515,
        frame: 7801,
        path: "build/certify/oracle/event-battle-field/frame_7801.png",
        sha: "4a77ff48243155c12df9f89d5ea3e8d164e4ea11c47bf683bbe6ec1ae502b4a8",
        rect: Rect::new(0, 104, 320, 16),
    },
    PairPin {
        name: "event-battle-portrait-covered",
        tick: 519,
        frame: 7805,
        path: "build/certify/oracle/event-battle-field/frame_7805.png",
        sha: "554226177814da8089c9483faaf4ff625028d93497a719c4ebca286de088dc91",
        rect: Rect::new(0, 72, 320, 80),
    },
    PairPin {
        name: "event-battle-window-covered",
        tick: 526,
        frame: 7812,
        path: "build/certify/oracle/event-battle-field/frame_7812.png",
        sha: "ac61aa29595ccdc8674f4a77637b073efc25413dba2c899c2b176aa1befb0a7e",
        rect: Rect::new(0, 16, 320, 192),
    },
    PairPin {
        name: "event-battle-white-first",
        tick: 528,
        frame: 7814,
        path: "build/certify/oracle/event-battle-entry/frame_7814.png",
        sha: "779f77ad9bb3403f7714ccd9996486fa80fa41c4165bce2d6596afc57844f94d",
        rect: FULL,
    },
    PairPin {
        name: "event-battle-white-hold",
        tick: 554,
        frame: 7840,
        path: "build/certify/oracle/event-battle-entry/frame_7840.png",
        sha: "779f77ad9bb3403f7714ccd9996486fa80fa41c4165bce2d6596afc57844f94d",
        rect: FULL,
    },
];

const ENCOUNTER_PAIRS: &[PairPin] = &[
    PairPin {
        name: "encounter-white-first",
        tick: 46,
        frame: 24794,
        path: "build/certify/oracle/encounter-entry/frame_24794.png",
        sha: "779f77ad9bb3403f7714ccd9996486fa80fa41c4165bce2d6596afc57844f94d",
        rect: FULL,
    },
    PairPin {
        name: "encounter-white-hold",
        tick: 62,
        frame: 24810,
        path: "build/certify/oracle/encounter-entry/frame_24810.png",
        sha: "779f77ad9bb3403f7714ccd9996486fa80fa41c4165bce2d6596afc57844f94d",
        rect: FULL,
    },
];

fn frame_rgb(frame: &Frame) -> Rgb {
    Rgb {
        width: WIDTH,
        height: HEIGHT,
        pixels: frame.rgb().to_vec(),
    }
}

fn rect_has_non_white(frame: &Frame, rect: Rect) -> bool {
    let target = white();
    (rect.y..rect.y + rect.height).any(|y| {
        (rect.x..rect.x + rect.width).any(|x| {
            frame
                .pixel(x as usize, y as usize)
                .is_some_and(|p| p != target)
        })
    })
}

fn region(rect: Rect) -> Region {
    let at = |value: i32| usize::try_from(value).expect("a region inside the frame");
    Region {
        x: at(rect.x),
        y: at(rect.y),
        width: at(rect.width),
        height: at(rect.height),
    }
}

fn pinned(path: &str, sha256: &str) -> Option<Vec<u8>> {
    let bytes = match std::fs::read(psiv_testkit::repo_root().join(path)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("{path} not present; skipping");
            return None;
        }
        Err(error) => panic!("cannot read {path}: {error}"),
    };
    let digest = kit_oracle::sha256(&bytes);
    assert_eq!(digest, sha256, "{path} is not the pinned file");
    Some(bytes)
}

fn verify_pair_against_oracle(pin: &PairPin, drawn: &Frame, probe_pixel: (i32, i32)) -> bool {
    drawn
        .covered(pin.rect)
        .unwrap_or_else(|err| panic!("{} ({}): {err}", pin.name, pin.rect));
    let Some(bytes) = pinned(pin.path, pin.sha) else {
        return false;
    };
    let oracle = read_rgb(&bytes).expect("pinned oracle PNG decodes");
    let area = region(pin.rect);
    let software = frame_rgb(drawn);
    let mismatch = first_mismatch(&software, &oracle, area).expect("comparable");
    let error = region_rmse(&software, &oracle, area).expect("comparable");
    assert_eq!(
        mismatch, None,
        "{} tick {} frame {} ({}): rmse={error:.6}",
        pin.name, pin.tick, pin.frame, pin.rect
    );
    assert_eq!(
        error, 0.0,
        "{} tick {} frame {}",
        pin.name, pin.tick, pin.frame
    );

    // Negative control: 1-pixel perturbation inside the certified region fails at that pixel.
    let (px, py) = probe_pixel;
    let original = drawn
        .pixel(px as usize, py as usize)
        .expect("probe inside frame");
    let flipped = [original[0] ^ 1, original[1], original[2]];
    let mut perturbed = drawn.clone();
    perturbed.put(px, py, flipped);
    assert_eq!(
        first_mismatch(&frame_rgb(&perturbed), &oracle, area).expect("comparable"),
        Some(Mismatch {
            x: px as usize,
            y: py as usize,
            left: flipped,
            right: original,
        }),
        "{} perturbation control",
        pin.name
    );
    assert!(region_rmse(&frame_rgb(&perturbed), &oracle, area).expect("comparable") > 0.0);
    eprintln!(
        "{} matched frame {} at tick {} over {}",
        pin.name, pin.frame, pin.tick, pin.rect
    );
    true
}

#[test]
fn the_event_battle_above_windows_pairs_match_the_oracle() {
    let Some(pack) = psiv_testkit::runtime_pack("manifest.json") else {
        return;
    };
    let overlay = PackOverlay::base(&pack);
    let data = GameData::load(&pack).expect("the pack loads");
    let renderer = Renderer::load(&data, &overlay).expect("the software renderer loads");
    let files = BattleFiles::load_overlay(&overlay).expect("battle files load");

    let build = || {
        let mut session = scene_fixture(data.clone(), 0x7D, StepFrames::default())
            .expect("the $7D fixture exists")
            .expect("the $7D fixture builds");
        session.enable_battles(&files).expect("battles enable");
        let mut animation = FieldAnimation::default();
        let scene = SceneVisuals::default();
        animation.enter_field(&session);
        (session, animation, scene, RetailPace::default())
    };
    let (mut session, mut animation, mut scene, mut pace) = build();
    let (mut skip_session, mut skip_animation, mut skip_scene, mut skip_pace) = build();

    let mut seen = 0usize;
    let mut compared = 0usize;
    let max_tick = EVENT_PAIRS.last().unwrap().tick;
    for step in 1..max_tick {
        animation.begin_tick(&mut scene, Some(session.activity()));
        skip_animation.begin_tick(&mut skip_scene, Some(skip_session.activity()));
        if step == 30 {
            assert!(session.debug_start_event(0x7D));
            assert!(skip_session.debug_start_event(0x7D));
        }
        let frame = pace.field_frame(&mut session);
        let skip_frame = skip_pace.field_frame(&mut skip_session);
        let observed = animation.observe(&session, &frame);
        let skip_observed = skip_animation.observe(&skip_session, &skip_frame);
        let tick = step + 1;

        let Some(pin) = EVENT_PAIRS.iter().find(|pair| pair.tick == tick) else {
            continue;
        };
        seen += 1;
        let observed = observed.unwrap_or_else(|| panic!("{} lost field observation", pin.name));
        let skip_observed =
            skip_observed.unwrap_or_else(|| panic!("{} skip lost field observation", pin.name));
        let drawn = renderer
            .render_field(&observed, &overlay)
            .unwrap_or_else(|err| panic!("{} failed to render: {err}", pin.name));
        assert_eq!(
            renderer.render_field(&observed, &overlay).unwrap(),
            drawn,
            "{} repeat draw",
            pin.name
        );
        assert_eq!(
            renderer.render_field(&skip_observed, &overlay).unwrap(),
            drawn,
            "{} skipped-draw equivalence",
            pin.name
        );

        let bare_err = if session.runtime().event_battle_entry_band().is_some() {
            Unsupported::Overlay("a battle's entry band")
        } else {
            Unsupported::Overlay("a battle's entry screen")
        };
        assert_eq!(renderer.render(&session), Err(bare_err));
        let is_band = session.runtime().battle_entry_screen().is_none();
        let expected_err = if is_band {
            Unsupported::Overlay("a battle's entry band")
        } else {
            Unsupported::Overlay("a battle's entry screen")
        };
        let mut unobserved = animation.clone();
        unobserved.display.clear();
        assert_eq!(
            renderer.render_field(&unobserved.sample(&session, None), &overlay),
            Err(expected_err)
        );

        match pin.name {
            "event-battle-band-first" => {
                // Portrait bottom rows and text window stay visible beneath the band.
                drawn.covered(Rect::new(40, 120, 48, 32)).unwrap();
                drawn.covered(WINDOW).unwrap();
                assert!(rect_has_non_white(&drawn, Rect::new(40, 120, 48, 32)));
                assert!(rect_has_non_white(&drawn, WINDOW));
            }
            "event-battle-portrait-covered" => {
                drawn.covered(PORTRAIT).unwrap();
                drawn.covered(WINDOW).unwrap();
                assert!(rect_has_non_white(&drawn, WINDOW));
            }
            "event-battle-window-covered" => {
                drawn.covered(PORTRAIT).unwrap();
                drawn.covered(WINDOW).unwrap();
            }
            _ => {}
        }

        let probe = match pin.name {
            "event-battle-band-first" => (56, 110),
            "event-battle-portrait-covered" => (56, 120),
            "event-battle-window-covered" => (100, 180),
            _ => (WIDTH as i32 - 1, HEIGHT as i32 - 1),
        };
        if verify_pair_against_oracle(pin, &drawn, probe) {
            compared += 1;
        }
    }
    assert_eq!(seen, EVENT_PAIRS.len());
    eprintln!(
        "compared {compared}/{} local event-battle AboveWindows oracle frames",
        EVENT_PAIRS.len()
    );
}

#[test]
fn the_encounter_above_windows_pairs_match_the_oracle() {
    let Some(pack) = psiv_testkit::runtime_pack("manifest.json") else {
        return;
    };
    let overlay = PackOverlay::base(&pack);
    let data = GameData::load(&pack).expect("the pack loads");
    let renderer = Renderer::load(&data, &overlay).expect("the software renderer loads");
    let files = BattleFiles::load_overlay(&overlay).expect("battle files load");

    let build = || {
        let mut session =
            encounter_entry_fixture(data.clone(), StepFrames::default()).expect("fixture builds");
        session.enable_battles(&files).expect("battles enable");
        let mut animation = FieldAnimation::default();
        let scene = SceneVisuals::default();
        animation.enter_field(&session);
        (session, animation, scene)
    };
    let (mut session, mut animation, mut scene) = build();
    let (mut skip_session, mut skip_animation, mut skip_scene) = build();

    let mut seen = 0usize;
    let mut compared = 0usize;
    let max_tick = ENCOUNTER_PAIRS.last().unwrap().tick;
    for step in 1..max_tick {
        animation.begin_tick(&mut scene, Some(session.activity()));
        skip_animation.begin_tick(&mut skip_scene, Some(skip_session.activity()));
        if step == 30 {
            session.debug_encounter_entry(0x8A);
            skip_session.debug_encounter_entry(0x8A);
        }
        let frame = session.frame(Pad::NEUTRAL);
        let skip_frame = skip_session.frame(Pad::NEUTRAL);
        let observed = animation.observe(&session, &frame);
        let skip_observed = skip_animation.observe(&skip_session, &skip_frame);
        let tick = step + 1;

        let Some(pin) = ENCOUNTER_PAIRS.iter().find(|pair| pair.tick == tick) else {
            continue;
        };
        seen += 1;
        let observed = observed.unwrap_or_else(|| panic!("{} lost field observation", pin.name));
        let skip_observed =
            skip_observed.unwrap_or_else(|| panic!("{} skip lost field observation", pin.name));
        let drawn = renderer
            .render_field(&observed, &overlay)
            .unwrap_or_else(|err| panic!("{} failed to render: {err}", pin.name));
        assert_eq!(renderer.render_field(&observed, &overlay).unwrap(), drawn);
        assert_eq!(
            renderer.render_field(&skip_observed, &overlay).unwrap(),
            drawn
        );
        assert_eq!(
            renderer.render(&session),
            Err(Unsupported::Overlay("a battle's entry screen"))
        );
        let mut unobserved = animation.clone();
        unobserved.display.clear();
        assert_eq!(
            renderer.render_field(&unobserved.sample(&session, None), &overlay),
            Err(Unsupported::Overlay("a battle's entry screen"))
        );
        if verify_pair_against_oracle(pin, &drawn, (WIDTH as i32 - 1, HEIGHT as i32 - 1)) {
            compared += 1;
        }
    }
    assert_eq!(seen, ENCOUNTER_PAIRS.len());
    eprintln!(
        "compared {compared}/{} local encounter AboveWindows oracle frames",
        ENCOUNTER_PAIRS.len()
    );
}
