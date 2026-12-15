//! Read the public transition state at measured ages.
use psiv_frame::Rect;
use psiv_frame::transitions::{
    Transition, TransitionColor, TransitionGeometry, TransitionKind, TransitionVisual,
    after_palette_fade_in,
};

#[test]
fn shared_cover_geometry_keeps_the_retail_band_and_opens_from_the_field_centre() {
    // A fractional client aperture centred on the game, with viewport
    // margins that cannot participate in the opening's first eighth.
    let view = [-53.25, -21.25, 426.5, 266.5];
    let retail = [320.0, 224.0];
    assert_eq!(
        TransitionGeometry::Full.rects_over(view, retail),
        [Some(view), None, None, None],
    );
    let band = TransitionGeometry::Band(Rect::new(0, 104, 320, 16));
    assert_eq!(
        band.rects_over([25.5, 10.25, 480.0, 280.0], [400.0, 224.0]),
        [Some([105.5, 142.25, 320.0, 16.0]), None, None, None],
    );
    let mut reveal = Transition::new(TransitionKind::GameStart);
    age_to(&mut reveal, 1);
    let wipe = reveal.visual().unwrap().geometry;
    assert_eq!(
        wipe.rects_over(view, retail),
        [
            Some([-54.0, -22.0, 428.0, 120.0]),
            Some([-54.0, 126.0, 428.0, 120.0]),
            Some([-54.0, 98.0, 194.0, 28.0]),
            Some([180.0, 98.0, 194.0, 28.0]),
        ],
    );
    assert_eq!(
        wipe.rects_over(view, [400.0, 224.0])[3],
        Some([185.0, 98.0, 189.0, 28.0]),
    );
    assert_eq!(
        wipe.retail_rects(),
        [
            Some(Rect::new(0, 0, 320, 98)),
            Some(Rect::new(0, 126, 320, 98)),
            Some(Rect::new(0, 98, 140, 28)),
            Some(Rect::new(180, 98, 140, 28)),
        ],
    );
}

#[test]
fn the_entry_band_is_opaque_for_one_frame() {
    let band = psiv_runtime::EventBattleBand {
        top: 104,
        bottom: 120,
        word: 0xEEE,
    };
    let mut cover = Transition::new(TransitionKind::Band(band));
    let visual = cover.visual().expect("band drawn on its supplied frame");
    assert_eq!(
        visual.geometry,
        TransitionGeometry::Band(Rect::new(0, 104, 320, 16))
    );
    assert_eq!(visual.color, TransitionColor::Cram(0xEEE));
    assert_eq!(visual.level, 7);
    assert!(cover.tick());
    assert_eq!(cover.visual(), None);
}

#[test]
fn a_palette_fade_in_ends_only_the_doorway_cover() {
    for age in [0, 1, 13, 40, 70] {
        let mut doorway = Transition::new(TransitionKind::Doorway);
        age_to(&mut doorway, age);
        assert_eq!(after_palette_fade_in(Some(doorway)), None, "age {age}");
    }
    for kind in [
        TransitionKind::SceneStart,
        TransitionKind::GameStart,
        TransitionKind::SceneFadeIn,
        TransitionKind::SceneFadeOut,
    ] {
        let mut cover = Transition::new(kind);
        age_to(&mut cover, 3);
        assert_eq!(after_palette_fade_in(Some(cover)), Some(cover), "{kind:?}");
    }
    assert_eq!(after_palette_fade_in(None), None);
}

fn age_to(transition: &mut Transition, age: u16) {
    for _ in 0..age {
        transition.tick();
    }
}

#[test]
fn doorway_matches_thirteen_fade_hold_and_thirteen_fade_in() {
    let mut transition = Transition::new(TransitionKind::Doorway);
    assert!(transition.visual().is_none());

    age_to(&mut transition, 1);
    assert_eq!(transition.visual().unwrap().level, 1);
    age_to(&mut transition, 12);
    assert_eq!(transition.visual().unwrap().level, 7);
    age_to(&mut transition, 54);
    assert_eq!(transition.visual().unwrap().level, 7);
    age_to(&mut transition, 1);
    assert_eq!(transition.visual().unwrap().level, 6);
    age_to(&mut transition, 11);
    assert_eq!(transition.visual().unwrap().level, 1);
    age_to(&mut transition, 1);
    assert!(transition.finished());
    assert!(transition.visual().is_none());
}

#[test]
fn scene_edges_match_the_observed_black_ramp() {
    let mut start = Transition::new(TransitionKind::SceneStart);
    assert_eq!(start.visual().unwrap().level, 7);
    age_to(&mut start, 1);
    assert_eq!(start.visual().unwrap().level, 1);
    age_to(&mut start, 12);
    assert_eq!(start.visual().unwrap().level, 7);
    age_to(&mut start, 24);
    assert!(start.finished());
}

/// A cutscene's return blacks the screen out once: the runtime's
/// `FieldReload { setup, fade }` is one `SceneFadeIn` of `setup + fade`
/// frames. The principal's retail return is 55 mode-8 frames, black
/// through 10734 and a 13-frame ramp to full at 10747 (docs/field/
/// TRANSITIONS_DECODED.md); the fade's 16 frames end in that ramp.
#[test]
fn a_cutscene_return_is_one_black_hold_then_one_ramp() {
    let mut ret = Transition::reload_fade_in(39 + 16);
    let mut levels = vec![ret.visual().unwrap().level];
    while !ret.tick() {
        levels.push(ret.visual().map_or(0, |visual| visual.level));
    }
    assert_eq!(levels.len(), 55, "the return spends the measured frames");
    assert!(levels[..42].iter().all(|&level| level == 7), "black hold");
    assert_eq!(levels[42], 6, "first ramp step");
    assert_eq!(levels[54], 0, "clear on the last frame");
    let ramp = &levels[42..];
    assert!(ramp.windows(2).all(|pair| pair[1] <= pair[0]), "{ramp:?}");
    let darkest_again = levels[43..].iter().position(|&level| level == 7);
    assert_eq!(
        darkest_again, None,
        "no second blackout after the ramp starts"
    );
}

/// Tape 36's teleport to MILE, frame by frame from 8390 (the frame the
/// menu exits, after the last window closed): the field being left steps
/// every two frames to black at 8403 (`SceneFadeOut`, on
/// `RuntimeEvent::TeleportFadeOut`), the overworld loads on 8404 and its
/// 61 rows hold black, ramp from 8452 and clear at 8464 (`SceneFadeIn` of
/// the rows, on `RuntimeEvent::Teleported`); control returns at 8465.
#[test]
fn a_teleport_fades_out_then_spends_the_destinations_load_rows() {
    let mut levels = Vec::new();
    let mut fade_out = Transition::new(TransitionKind::SceneFadeOut);
    let mut load = None;
    for frame in 8390..8465 {
        // The shell ticks the cover before the frame's events start one.
        if frame > 8390 {
            if let Some(load) = load.as_mut() {
                Transition::tick(load);
            } else {
                fade_out.tick();
            }
        }
        if frame == 8404 {
            assert!(fade_out.finished(), "the fade-out is over at the load");
            load = Some(Transition::reload_fade_in(61));
        }
        let current = load.unwrap_or(fade_out);
        levels.push(current.visual().map_or(0, |visual| visual.level));
    }
    let at = |frame: usize| levels[frame - 8390];
    assert_eq!(at(8390), 0);
    assert_eq!((at(8391), at(8392), at(8393)), (1, 1, 2));
    assert_eq!(at(8403), 7, "black");
    assert!(
        (8403..=8451).all(|frame| at(frame) == 7),
        "the load's black rows"
    );
    assert_eq!((at(8452), at(8453), at(8454)), (6, 6, 5));
    assert_eq!(at(8464), 0, "clear on the load's last row");
    let mut load = load.unwrap();
    assert!(load.tick(), "finished at 8465");
}

/// A runtime screen covers the frame it is set on, opaque in its own
/// colour, and is gone after one tick unless the shell sets it again.
#[test]
fn a_screen_lasts_the_one_frame_it_is_set_on() {
    let mut screen = Transition::new(TransitionKind::Screen(0xCCC));
    let visual = screen.visual().unwrap();
    assert_eq!(visual.color, TransitionColor::Cram(0xCCC));
    assert_eq!(visual.level, 7);
    assert_eq!(visual.geometry, TransitionGeometry::Full);
    assert!(screen.tick(), "finished after its frame");
    assert!(screen.visual().is_none());
}

#[test]
fn game_start_opens_the_center_window_for_eight_frames() {
    let mut transition = Transition::new(TransitionKind::GameStart);
    assert_eq!(
        transition.visual().unwrap().geometry,
        TransitionGeometry::Full
    );
    age_to(&mut transition, 4);
    let TransitionGeometry::Wipe(wipe) = transition.visual().unwrap().geometry else {
        panic!("expected a half-open window");
    };
    assert_eq!(
        wipe.rects_in([0.0, 0.0, 320.0, 224.0]),
        [
            [0.0, 0.0, 320.0, 56.0],
            [0.0, 168.0, 320.0, 56.0],
            [0.0, 56.0, 80.0, 112.0],
            [240.0, 56.0, 80.0, 112.0],
        ]
    );
    // The field can supply a wider surface with a fractional origin.
    assert_eq!(
        wipe.rects_in([-10.25, 50.5, 400.5, 240.25]),
        [
            [-10.25, 50.5, 400.5, 60.0625],
            [-10.25, 230.6875, 400.5, 60.0625],
            [-10.25, 110.5625, 100.125, 120.125],
            [290.125, 110.5625, 100.125, 120.125],
        ]
    );
    age_to(&mut transition, 4);
    assert!(transition.visual().is_none());
    assert!(!transition.finished());
    age_to(&mut transition, 10);
    assert!(transition.finished());
}

#[test]
fn palette_ramps_change_on_odd_ages_and_hold_each_step_for_two_frames() {
    for (kind, levels) in [
        (
            TransitionKind::SceneFadeOut,
            [0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7],
        ),
        (
            TransitionKind::SceneFadeIn,
            [7, 6, 6, 5, 5, 4, 4, 3, 3, 2, 2, 1, 1, 0],
        ),
    ] {
        let mut transition = Transition::new(kind);
        for (age, level) in levels.into_iter().enumerate() {
            assert_eq!(
                transition.visual(),
                Some(TransitionVisual {
                    color: TransitionColor::Black,
                    level,
                    geometry: TransitionGeometry::Full,
                }),
                "{kind:?} age {age}"
            );
            transition.tick();
        }
        assert!(transition.finished());
        assert_eq!(transition.visual(), None);
    }
}

#[test]
fn retail_wipe_opens_by_forty_columns_and_twenty_eight_rows_per_tick() {
    let mut transition = Transition::new(TransitionKind::GameStart);
    for age in 1..=7 {
        assert!(!transition.tick());
        let visual = transition.visual().unwrap();
        assert_eq!((visual.color, visual.level), (TransitionColor::Black, 7));
        let TransitionGeometry::Wipe(wipe) = visual.geometry else {
            panic!("expected an open window at age {age}");
        };
        let x = 160 - 20 * age;
        let y = 112 - 14 * age;
        let h = 28 * age;
        assert_eq!(
            wipe.retail_rects(),
            [
                Rect::new(0, 0, 320, y),
                Rect::new(0, 224 - y, 320, y),
                Rect::new(0, y, x, h),
                Rect::new(320 - x, y, x, h),
            ],
            "age {age}"
        );
    }
}

#[test]
fn repeated_reads_do_not_spend_a_frame_even_when_the_cover_is_gone() {
    let mut transition = Transition::new(TransitionKind::GameStart);
    for age in 0..=18 {
        let before = transition;
        let first = transition.visual();
        assert_eq!(first.is_some(), age < 8);
        assert_eq!(transition.finished(), age == 18);
        assert_eq!(transition.visual(), first);
        assert_eq!(transition, before);
        assert_eq!(transition.tick(), age >= 17);
    }
}

#[test]
fn the_wipe_covers_the_margins_without_opening_them_in_the_field() {
    let mut t = Transition::new(TransitionKind::GameStart);
    for step in 1..=7 {
        t.tick();
        let TransitionGeometry::Wipe(wipe) = t.visual().unwrap().geometry else {
            panic!("step {step} should show part of the field");
        };
        let open = step as f32;
        // A 1280x800 client zoomed threefold, plus a wide player view.
        for (outer, surface) in [
            ([1280.0 / 3.0, 800.0 / 3.0], [320.0, 224.0]),
            ([544.0, 260.0], [480.0, 224.0]),
        ] {
            let [w, h] = outer;
            let [top, bottom, left, right] = wipe.rects_over([-w / 2.0, -h / 2.0, w, h], surface);
            let near = |a: f32, b: f32| assert!((a - b).abs() < 0.0001, "{a} != {b}");
            near(top[1] + top[3], -14.0 * open);
            near(bottom[1], 14.0 * open);
            near(left[0] + left[2], -surface[0] * open / 16.0);
            near(right[0], surface[0] * open / 16.0);
            near(right[0] + right[2], w / 2.0);
            near(left[1], top[1] + top[3]);
            near(left[1] + left[3], bottom[1]);
            assert_eq!(top[2], w);
            assert_eq!(bottom[2], w);
        }
    }
}

#[test]
fn the_cover_rounds_each_channel_once_and_drops_the_transfer_at_black() {
    let mut t = Transition::new(TransitionKind::SceneFadeOut);
    for age in 0u32..14 {
        let v = t.visual().unwrap();
        let k = age.div_ceil(2);
        if k == 0 || k == 7 {
            assert!(v.black_ramp().is_none());
        } else {
            let row = v.black_ramp().expect("a partial fade");
            for (value, &byte) in row.iter().enumerate() {
                // Check the interval independently of how the table rounds.
                let exact = value as u32 * (7 - k);
                assert!(
                    exact.abs_diff(u32::from(byte) * 7) <= 3,
                    "age {age}, input {value}"
                );
            }
        }
        t.tick();
    }
}
