//! Whole-frame compose oracle checks for title boot, opening crawl and
//! `camp-root` (both pinned `camp_fixture` and ordinary unpinned playback)
//! through [`PresentationState`] and [`Renderer::compose_frame`] (#886).

use psiv_data::{GameData, PRESENTATION_FILE, PackOverlay};
use psiv_frame::animation::DebugCampReceiptPin;
use psiv_frame::software::{RenderOptions, Renderer};
use psiv_runtime::{Button, Pad, RetailPace, Session, TitlePhase, TitleWindow};

use crate::camp_root_fixture::{
    CAMERA, MAP, NATIVE_MAIN_FRAME_COUNT, ORACLE_FRAME, ORACLE_FRAME_NUMBER, ORACLE_RGB_SHA256,
    ORACLE_SHA256, SHOT_TICK, camp_fixture_session,
};
use crate::camp_root_ordinary::pre_camp_idle_session;
use crate::compose_verify::{
    ComposeHost, FULL, PairPin, VerifyReport, load_retail_pack, verify_pair,
};

pub const TITLE_PAIR: PairPin = PairPin {
    name: "title",
    tick: 480,
    frame: 450,
    path: "oracle/frames/title/frame_450.png",
    sha: "8cebd30d62a7b5b0c3ad634ec6efc5ab6ab62e088d6166835d447c843df18c10",
    rgb_sha: Some("5972cc0bceccbfb60e1823401e24e19cedfa01afb1104125bf668cc9620ee321"),
    rect: FULL,
};

pub const OPENING_PAIRS: &[PairPin] = &[
    PairPin {
        name: "opening-p1",
        tick: 3550,
        frame: 4000,
        path: "oracle/frames/opening/frame_4000.png",
        sha: "4df2ef0f63697bdb0cb7be6bd80c6e23a6ac91942e150b0763ea0d865b890455",
        rgb_sha: None,
        rect: FULL,
    },
    PairPin {
        name: "opening-p2",
        tick: 4550,
        frame: 5200,
        path: "oracle/frames/opening/frame_5200.png",
        sha: "d80b93dbd866e990b611ee358380622531d007d9b9b3873d58318225182e2b74",
        rgb_sha: None,
        rect: FULL,
    },
];

pub const CAMP_ROOT_PAIR: PairPin = PairPin {
    name: "camp-root",
    tick: SHOT_TICK,
    frame: ORACLE_FRAME_NUMBER,
    path: ORACLE_FRAME,
    sha: ORACLE_SHA256,
    rgb_sha: Some(ORACLE_RGB_SHA256),
    rect: FULL,
};

#[test]
fn title_pair_composes_through_presentation_state() {
    let Some(pack) = load_retail_pack("title/palette_cycle.json", "title") else {
        return;
    };
    let overlay = PackOverlay::base(&pack);
    let data = GameData::load(&pack).unwrap();
    let renderer = Renderer::load(&data, &overlay).unwrap();

    let build = || {
        let session = Session::start(data.clone()).power_on().unwrap();
        ComposeHost::new(session, &data, &overlay, false)
    };
    let mut host = build();
    let mut skip = build();

    let mut pre_settle = None;
    // present_title_view updates the nodes at tick 480, but title_debug_shot
    // reads the viewport rendered after tick 479.
    for step in 1..TITLE_PAIR.tick {
        let _ = host.step(Pad::NEUTRAL, &overlay);
        let _ = skip.step(Pad::NEUTRAL, &overlay);
        if step == 448 {
            // Last transfer tick before background and logo settle.
            assert_eq!(host.session.title().unwrap().ticks, 247);
            pre_settle = Some(host.compose_checked(
                &renderer,
                &overlay,
                RenderOptions::default(),
                "title-pre-settle-448",
            ));
        }
    }

    let view = host.session.title().expect("title stays active");
    assert_eq!(
        (view.phase, view.window),
        (TitlePhase::Reveal, TitleWindow::None)
    );
    assert_eq!((view.ticks, view.elapsed), (278, 479));

    let drawn = host.compose_shot(
        &mut skip,
        &renderer,
        &overlay,
        RenderOptions::default(),
        &TITLE_PAIR,
    );
    assert_ne!(
        pre_settle.expect("captured transfer tick 448"),
        drawn,
        "title tick 448 must differ from settled tick 479"
    );

    let mut report = VerifyReport::new("title");
    report.record(&TITLE_PAIR, verify_pair(&TITLE_PAIR, &drawn));
    host.assert_unobserved_refused(&renderer, &overlay, RenderOptions::default(), "title");
    report.finish(1);
}

#[test]
fn opening_pairs_compose_through_presentation_state() {
    let Some(pack) = load_retail_pack(PRESENTATION_FILE, "opening") else {
        return;
    };
    let overlay = PackOverlay::base(&pack);
    let data = GameData::load(&pack).unwrap();
    let renderer = Renderer::load(&data, &overlay).unwrap();

    let build = || {
        let session = Session::start(data.clone())
            .with_title_autostart(true)
            .power_on()
            .unwrap();
        (
            ComposeHost::new(session, &data, &overlay, false),
            RetailPace::default(),
        )
    };
    let (mut host, mut pace) = build();
    let (mut skip, mut skip_pace) = build();

    let mut report = VerifyReport::new("opening");
    let mut pre_ramp = None;
    let mut p1_frame = None;
    let mut p2_frame = None;

    for step in 1..4550u32 {
        let token = host.state.begin_tick(Some(host.session.activity()));
        let skip_token = skip.state.begin_tick(Some(skip.session.activity()));
        let frame = if host.session.title().is_some() {
            host.session.frame(Pad::NEUTRAL)
        } else {
            pace.field_frame(&mut host.session)
        };
        let skip_frame = if skip.session.title().is_some() {
            skip.session.frame(Pad::NEUTRAL)
        } else {
            skip_pace.field_frame(&mut skip.session)
        };
        let _ = host
            .state
            .observe_frame(token, &host.session, frame, &overlay);
        let _ = skip
            .state
            .observe_frame(skip_token, &skip.session, skip_frame, &overlay);
        let tick = step + 1;

        if pre_ramp.is_none()
            && host.state.opening_visible()
            && host.state.text_plane().is_visible()
            && host.state.text_plane().colour() != [1.0; 3]
        {
            pre_ramp = Some(host.compose_checked(
                &renderer,
                &overlay,
                RenderOptions::default(),
                "opening-pre-ramp",
            ));
        }

        for pair in OPENING_PAIRS.iter().filter(|p| p.tick == tick) {
            let drawn = host.compose_shot(
                &mut skip,
                &renderer,
                &overlay,
                RenderOptions::default(),
                pair,
            );
            report.record(pair, verify_pair(pair, &drawn));
            match pair.name {
                "opening-p1" => p1_frame = Some(drawn),
                "opening-p2" => p2_frame = Some(drawn),
                _ => {}
            }
        }
    }

    let pre_ramp = pre_ramp.expect("observed pre-ramp opening crawl frame");
    let p1 = p1_frame.expect("captured opening-p1");
    let p2 = p2_frame.expect("captured opening-p2");
    assert_ne!(pre_ramp, p1, "pre-ramp crawl colour must differ from p1");
    assert_ne!(p1, p2, "opening-p1 and opening-p2 must differ");

    host.assert_unobserved_refused(&renderer, &overlay, RenderOptions::default(), "opening");
    report.finish(OPENING_PAIRS.len());
}

#[test]
fn camp_root_pair_composes_through_presentation_state() {
    let Some(pack) = load_retail_pack("manifest.json", "camp-root") else {
        return;
    };
    let overlay = PackOverlay::base(&pack);
    let data = GameData::load(&pack).unwrap();
    let renderer = Renderer::load(&data, &overlay).unwrap();

    // 1. Pinned `PSIV_DEBUG_CAMP=1` fixture path (`DebugCampReceiptPin::tape_22()`).
    let build_fixture = || {
        let session = camp_fixture_session(data.clone(), &overlay);
        ComposeHost::new(session, &data, &overlay, false)
    };
    let mut host = build_fixture();
    let mut skip = build_fixture();

    for step in 1..SHOT_TICK {
        host.step_debug_camp(&overlay, |_| {});
        skip.step_debug_camp(&overlay, |_| {});
        if step == 20 {
            host.compose_once(
                &renderer,
                &overlay,
                RenderOptions::default(),
                "camp-root lead-in",
            );
        }
    }
    assert_eq!(host.session.main_frame_count(), NATIVE_MAIN_FRAME_COUNT);
    assert_eq!(host.session.runtime().map_id().0, MAP);
    assert_eq!(host.session.runtime().camera().position(), CAMERA);
    assert!(host.session.camp_view().is_some());

    // The setup fixture idles for 29 ticks before camp opens. The idle
    // pose is known, but differs from the step in progress on the tape.
    let unpinned_fixture = host.compose_checked(
        &renderer,
        &overlay,
        RenderOptions::default(),
        "camp-root-unpinned-fixture",
    );
    unpinned_fixture.covered(FULL).expect("known idle pose");

    let pinned_options = RenderOptions {
        debug_camp_receipt: Some(DebugCampReceiptPin::tape_22()),
        ..RenderOptions::default()
    };
    let pinned_frame = host.compose_shot(
        &mut skip,
        &renderer,
        &overlay,
        pinned_options,
        &CAMP_ROOT_PAIR,
    );
    let mut changed = 0;
    for y in 0..psiv_frame::HEIGHT {
        for x in 0..psiv_frame::WIDTH {
            if unpinned_fixture.pixel(x, y) != pinned_frame.pixel(x, y) {
                assert!(
                    (136..152).contains(&x) && y < 24,
                    "outside slot 0 at ({x}, {y})"
                );
                changed += 1;
            }
        }
    }
    assert!(changed > 0, "the idle and stepping poses must differ");

    let mut report = VerifyReport::new("camp-root");
    report.record(&CAMP_ROOT_PAIR, verify_pair(&CAMP_ROOT_PAIR, &pinned_frame));
    host.assert_unobserved_refused(&renderer, &overlay, pinned_options, "camp-root-pinned");

    // 2. Ordinary unpinned playback (no `camp_fixture`, no `DebugCampReceiptPin`,
    //    `RenderOptions::default()`): f7605 -> 5 neutral steps -> Button::Camp -> 64 holds.
    let run_ordinary = |pre_camp_ticks: u32| {
        let session = pre_camp_idle_session(data.clone(), &overlay, MAP);
        let mut ord = ComposeHost::new(session, &data, &overlay, false);
        for _ in 0..pre_camp_ticks {
            let _ = ord.step(Pad::NEUTRAL, &overlay);
        }
        let _ = ord.step(Pad::new(Button::Camp), &overlay);
        assert!(
            ord.session.camp_view().is_some(),
            "ordinary Button::Camp opens camp"
        );
        for _ in 0..64 {
            let _ = ord.step(Pad::NEUTRAL, &overlay);
        }
        let drawn = ord.compose_checked(
            &renderer,
            &overlay,
            RenderOptions::default(),
            "camp-root-ordinary",
        );
        (ord, drawn)
    };
    let (mut ord, ordinary_frame) = run_ordinary(5);
    assert_eq!(ord.session.runtime().map_id().0, MAP);
    assert_eq!(ord.session.runtime().camera().position(), CAMERA);
    ordinary_frame
        .covered(FULL)
        .expect("ordinary camp-root covers all 71,680 pixels without DebugCampReceiptPin");
    assert_eq!(
        ordinary_frame, pinned_frame,
        "ordinary playback must match pinned camp_fixture across all 71,680 pixels"
    );

    // Negative controls on ordinary compose_frame playback:
    // early camp (slot 0 still idle) and moving the camp cursor both change the frame.
    let (_, early_frame) = run_ordinary(1);
    assert_ne!(
        early_frame, ordinary_frame,
        "early camp open must change slot 0 pixels"
    );
    let _ = ord.step(Pad::new(Button::Down), &overlay);
    let moved_cursor = ord.compose_checked(
        &renderer,
        &overlay,
        RenderOptions::default(),
        "camp-root-cursor-moved",
    );
    assert_ne!(
        moved_cursor, ordinary_frame,
        "moving the camp cursor must change composed pixels"
    );
    ord.assert_unobserved_refused(
        &renderer,
        &overlay,
        RenderOptions::default(),
        "camp-root-ordinary",
    );

    report.finish(1);
}
