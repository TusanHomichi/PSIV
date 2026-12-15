//! Whole-frame compose oracle checks for the unified Event `$7D` battle-entry
//! lifecycle (15 pairs), Encounter `$8A` entry (4 pairs), Ship destination
//! menu (`$800D`, 1 pair) and TELEPIPE camp menus (4 pairs) (#886).

use psiv_core::StepFrames;
use psiv_data::{BattleFiles, GameData, PRESENTATION_FILE, PackOverlay};
use psiv_frame::Rect;
use psiv_frame::software::{RenderOptions, Renderer};
use psiv_frame::transitions::{Transition, TransitionKind};
use psiv_runtime::{
    BattleStart, Button, CampPage, Pad, Session, camp_travel_fixture, encounter_entry_fixture,
};

use crate::camp_root_fixture::CAMP_TICK;
use crate::compose_verify::{
    ComposeHost, FULL, PairPin, VerifyReport, load_retail_pack, verify_pair,
};
use crate::{
    SceneRun, frame_is_solid, rect_has_non_color, run_scene_pairs, run_scene_pairs_with, white_rgb,
};

const RETAINED_WINDOW_RECT: Rect = Rect::new(24, 160, 272, 48);
const RETAINED_PORTRAIT_RECT: Rect = Rect::new(40, 104, 48, 48);
const RETAINED_RGB_SHA: &str = "e50a302f0e00c16417432258de66a46b277a22ab2b08fca77cb0f0bbb038ef81";
const RETAINED_PNG_SHA: &str = "00cd233b13851317267de94df08a237203ca1a6706622ce951b98a911aa8793c";

/// All 15 certified pairs across one continuous Event `$7D` run:
/// retained window -> `AboveWindows` band -> white hold -> battle load sweep ->
/// live battle opening handoff.
pub const EVENT_7D_PAIRS: &[PairPin] = &[
    PairPin {
        name: "retained-window-page",
        tick: 511,
        frame: 7797,
        path: "build/certify/oracle/retained-window-page/frame_7797.png",
        sha: RETAINED_PNG_SHA,
        rgb_sha: Some(RETAINED_RGB_SHA),
        rect: RETAINED_WINDOW_RECT,
    },
    PairPin {
        name: "retained-window-press",
        tick: 514,
        frame: 7800,
        path: "build/certify/oracle/event-battle-field/frame_7800.png",
        sha: RETAINED_PNG_SHA,
        rgb_sha: Some(RETAINED_RGB_SHA),
        rect: RETAINED_WINDOW_RECT,
    },
    PairPin {
        name: "retained-portrait-press",
        tick: 514,
        frame: 7800,
        path: "build/certify/oracle/event-battle-field/frame_7800.png",
        sha: RETAINED_PNG_SHA,
        rgb_sha: Some(RETAINED_RGB_SHA),
        rect: RETAINED_PORTRAIT_RECT,
    },
    PairPin {
        name: "event-battle-band-first",
        tick: 515,
        frame: 7801,
        path: "build/certify/oracle/event-battle-field/frame_7801.png",
        sha: "4a77ff48243155c12df9f89d5ea3e8d164e4ea11c47bf683bbe6ec1ae502b4a8",
        rgb_sha: None,
        rect: Rect::new(0, 104, 320, 16),
    },
    PairPin {
        name: "event-battle-portrait-covered",
        tick: 519,
        frame: 7805,
        path: "build/certify/oracle/event-battle-field/frame_7805.png",
        sha: "554226177814da8089c9483faaf4ff625028d93497a719c4ebca286de088dc91",
        rgb_sha: None,
        rect: Rect::new(0, 72, 320, 80),
    },
    PairPin {
        name: "event-battle-window-covered",
        tick: 526,
        frame: 7812,
        path: "build/certify/oracle/event-battle-field/frame_7812.png",
        sha: "ac61aa29595ccdc8674f4a77637b073efc25413dba2c899c2b176aa1befb0a7e",
        rgb_sha: None,
        rect: Rect::new(0, 16, 320, 192),
    },
    PairPin {
        name: "event-battle-white-first",
        tick: 528,
        frame: 7814,
        path: "build/certify/oracle/event-battle-entry/frame_7814.png",
        sha: "779f77ad9bb3403f7714ccd9996486fa80fa41c4165bce2d6596afc57844f94d",
        rgb_sha: None,
        rect: FULL,
    },
    PairPin {
        name: "event-battle-white-hold",
        tick: 554,
        frame: 7840,
        path: "build/certify/oracle/event-battle-entry/frame_7840.png",
        sha: "779f77ad9bb3403f7714ccd9996486fa80fa41c4165bce2d6596afc57844f94d",
        rgb_sha: None,
        rect: FULL,
    },
    PairPin {
        name: "event-battle-fade-first",
        tick: 571,
        frame: 7857,
        path: "build/certify/oracle/event-battle-entry/frame_7857.png",
        sha: "bc52c0c9edd58cefa3c17816ed999c5547513595e95883f4f07ee1a9bab483cb",
        rgb_sha: Some("69f1942b0031a8de312aa80882763aed339e44c8177ce48a2313d02ac5e43ecd"),
        rect: FULL,
    },
    PairPin {
        name: "event-battle-fade-second",
        tick: 573,
        frame: 7859,
        path: "build/certify/oracle/event-battle-entry/frame_7859.png",
        sha: "b41153eced26db30461f1db7f8b027e4559f91c4ad5c70334d1c4935661d9a72",
        rgb_sha: Some("91bfa8f0bf4f94749a2e3af3e366e441392d5b85ccd50d64a565626169283eec"),
        rect: FULL,
    },
    PairPin {
        name: "event-battle-sweep",
        tick: 577,
        frame: 7863,
        path: "build/certify/oracle/event-battle-sweep/frame_7863.png",
        sha: "8cdf0748f98b37d5e19cadb7749da9f9e9c980fa2b73f80a09276ec668b62730",
        rgb_sha: Some("f10110c13160a0b2b86a1c3a7d25932a15f4e8171e2e6db1d68540ffc36a2d25"),
        rect: FULL,
    },
    PairPin {
        name: "event-battle-settled",
        tick: 584,
        frame: 7870,
        path: "build/certify/oracle/event-battle-sweep/frame_7870.png",
        sha: "e2007010945afd6b24948e3289dd2f0933ba026c9a5a9b074f4035b812e65c56",
        rgb_sha: Some("b4b0db5d1663d577b610524384e11ae72a0c27990efa8408fa2f8aa319f85a32"),
        rect: FULL,
    },
    PairPin {
        name: "event-battle-before-roll",
        tick: 587,
        frame: 7873,
        path: "build/certify/oracle/event-battle-sweep/frame_7873.png",
        sha: "e2007010945afd6b24948e3289dd2f0933ba026c9a5a9b074f4035b812e65c56",
        rgb_sha: Some("b4b0db5d1663d577b610524384e11ae72a0c27990efa8408fa2f8aa319f85a32"),
        rect: FULL,
    },
    PairPin {
        name: "battle-opening-name",
        tick: 590,
        frame: 7876,
        path: "build/certify/oracle/battle-opening/frame_7876.png",
        sha: "87735643050c8cf8a1b909f7929cc81b1878fdba0984d180bd6a763e302dc9d6",
        rgb_sha: Some("e28d6f2a04ff2402637e63ee8a1d8e9922d56dcc36e42041e999b71fa6690119"),
        rect: FULL,
    },
    PairPin {
        name: "battle-opening-options",
        tick: 605,
        frame: 7891,
        path: "build/certify/oracle/battle-opening/frame_7891.png",
        sha: "c77a9d11d2bd215eaf568f02841ac6fba64f18381a84841e6e92cf619ed77216",
        rgb_sha: Some("b394253e47a9fb0de5b45360b56de429b20d02e38e4d4686112a44ff1467b155"),
        rect: FULL,
    },
];

pub const ENCOUNTER_8A_PAIRS: &[PairPin] = &[
    PairPin {
        name: "encounter-white-first",
        tick: 46,
        frame: 24794,
        path: "build/certify/oracle/encounter-entry/frame_24794.png",
        sha: "779f77ad9bb3403f7714ccd9996486fa80fa41c4165bce2d6596afc57844f94d",
        rgb_sha: None,
        rect: FULL,
    },
    PairPin {
        name: "encounter-white-hold",
        tick: 62,
        frame: 24810,
        path: "build/certify/oracle/encounter-entry/frame_24810.png",
        sha: "779f77ad9bb3403f7714ccd9996486fa80fa41c4165bce2d6596afc57844f94d",
        rgb_sha: None,
        rect: FULL,
    },
    PairPin {
        name: "encounter-fade-first",
        tick: 74,
        frame: 24822,
        path: "build/certify/oracle/encounter-entry/frame_24822.png",
        sha: "bc52c0c9edd58cefa3c17816ed999c5547513595e95883f4f07ee1a9bab483cb",
        rgb_sha: Some("69f1942b0031a8de312aa80882763aed339e44c8177ce48a2313d02ac5e43ecd"),
        rect: FULL,
    },
    PairPin {
        name: "encounter-fade-second",
        tick: 76,
        frame: 24824,
        path: "build/certify/oracle/encounter-entry/frame_24824.png",
        sha: "b41153eced26db30461f1db7f8b027e4559f91c4ad5c70334d1c4935661d9a72",
        rgb_sha: Some("91bfa8f0bf4f94749a2e3af3e366e441392d5b85ccd50d64a565626169283eec"),
        rect: FULL,
    },
];

pub const SHIP_MENU_PAIRS: &[PairPin] = &[PairPin {
    name: "ship-menu",
    tick: 101,
    frame: 7293,
    path: "build/certify/oracle/ship-menu/frame_7293.png",
    sha: "af4aaf169ea283c1784dad98822f02adcaa64684ccd3a5d037596df58f3300b8",
    rgb_sha: None,
    rect: FULL,
}];

pub const TELEPORT_TOWNS_PAIRS: &[PairPin] = &[PairPin {
    name: "teleport-towns",
    tick: 60,
    frame: 8090,
    path: "build/certify/oracle/teleport-towns/frame_8090.png",
    sha: "31176866ed7455c71d3126c9737798f74ddd85e3192ef5d919055fe833be2141",
    rgb_sha: None,
    rect: Rect::new(144, 104, 112, 96),
}];

pub const TELEPORT_MESSAGE_PAIRS: &[PairPin] = &[PairPin {
    name: "teleport-message",
    tick: 60,
    frame: 8340,
    path: "build/certify/oracle/teleport-message/frame_8340.png",
    sha: "654ca4af46c35ce3d428e8ae00d9e4f125c1484309b126f9e5f1edc6344bfccb",
    rgb_sha: None,
    rect: Rect::new(56, 168, 208, 40),
}];

pub const TELEPORT_CLOSE_PAIRS: &[PairPin] = &[
    PairPin {
        name: "teleport-close",
        tick: 33,
        frame: 8358,
        path: "build/certify/oracle/teleport-close/frame_8358.png",
        sha: "3ebdba42970ec29494ef93a372381a97fd557b5ca707b21974291ddf64e48a2f",
        rgb_sha: None,
        rect: Rect::new(56, 168, 208, 40),
    },
    PairPin {
        name: "teleport-close-towns",
        tick: 40,
        frame: 8365,
        path: "build/certify/oracle/teleport-close-towns/frame_8365.png",
        sha: "28524733090391752cf562879b1fc59abfe4556ee94369a415edef289f7965c3",
        rgb_sha: None,
        rect: Rect::new(144, 104, 112, 96),
    },
];

#[test]
fn event_7d_lifecycle_pairs_compose_through_presentation_state() {
    let Some(pack) = load_retail_pack(PRESENTATION_FILE, "event-7d-lifecycle") else {
        return;
    };
    let overlay = PackOverlay::base(&pack);
    let data = GameData::load(&pack).unwrap();
    let renderer = Renderer::load(&data, &overlay).unwrap();

    let mut load_ticks = 0usize;
    let mut saw_pre_white = false;
    let mut saw_tick_570_white = false;

    let report = run_scene_pairs_with(
        "event-7d-lifecycle",
        &data,
        &overlay,
        &renderer,
        SceneRun {
            event: 0x7D,
            event_frame: 30,
            use_retail_pace: true,
            enable_battles: true,
        },
        EVENT_7D_PAIRS,
        |tick, host| {
            if let Some(load) = host.session.runtime().battle_load_view() {
                assert_eq!(load.start, BattleStart::EventBattle(7));
                load_ticks += 1;
            }
            match tick {
                511 => assert_eq!(
                    host.session.main_frame_count(),
                    502,
                    "retained-window-page native main_frame_count"
                ),
                515 => {
                    let drawn = host.compose_checked(
                        &renderer,
                        &overlay,
                        RenderOptions::default(),
                        "event-7d-band-visibility",
                    );
                    // Portrait bottom rows and dialogue box stay visible beneath the band.
                    assert!(rect_has_non_color(
                        &drawn,
                        Rect::new(40, 120, 48, 32),
                        white_rgb()
                    ));
                    assert!(rect_has_non_color(
                        &drawn,
                        RETAINED_WINDOW_RECT,
                        white_rgb()
                    ));
                }
                519 => {
                    let drawn = host.compose_checked(
                        &renderer,
                        &overlay,
                        RenderOptions::default(),
                        "event-7d-portrait-covered-window-visible",
                    );
                    assert!(rect_has_non_color(
                        &drawn,
                        RETAINED_WINDOW_RECT,
                        white_rgb()
                    ));
                }
                527 => {
                    // Pre-white negative control: tick 527 still shows non-white field/band.
                    let pre = host.compose_checked(
                        &renderer,
                        &overlay,
                        RenderOptions::default(),
                        "event-7d-pre-white-527",
                    );
                    assert!(
                        rect_has_non_color(&pre, FULL, white_rgb()),
                        "tick 527 before event-battle-white-first must remain non-white"
                    );
                    saw_pre_white = true;
                }
                528 | 554 => {
                    assert_eq!(
                        host.state.display().transition().map(Transition::kind),
                        Some(TransitionKind::Screen(0x0EEE)),
                        "event-battle white at tick {tick} must come from AboveWindows Screen(0x0EEE)"
                    );
                }
                570 => {
                    // Transition edge: tick 570 is still solid white before fade-first at 571.
                    let hold = host.compose_checked(
                        &renderer,
                        &overlay,
                        RenderOptions::default(),
                        "event-7d-white-before-fade-570",
                    );
                    assert!(
                        frame_is_solid(&hold, FULL, white_rgb()),
                        "tick 570 immediately before fade-first must still be all-white"
                    );
                    saw_tick_570_white = true;
                }
                571 => {
                    assert!(
                        host.state.battle_active(),
                        "event-battle-fade-first must compose through active battle stage"
                    );
                    let fade = host.compose_checked(
                        &renderer,
                        &overlay,
                        RenderOptions::default(),
                        "event-7d-fade-non-white-571",
                    );
                    assert!(
                        rect_has_non_color(&fade, FULL, white_rgb()),
                        "event-battle-fade-first must drop below solid white"
                    );
                }
                590 | 605 => {
                    assert!(
                        host.state.battle_active() && host.session.battle_active(),
                        "battle opening at tick {tick} must hand off to live BattleMode"
                    );
                }
                _ => {}
            }
        },
    );
    assert_eq!(load_ticks, 20, "event $7D battle load spans 20 ticks");
    assert!(saw_pre_white && saw_tick_570_white);
    report.finish(EVENT_7D_PAIRS.len());
}

#[test]
fn encounter_8a_entry_pairs_compose_through_presentation_state() {
    let Some(pack) = load_retail_pack(PRESENTATION_FILE, "encounter-8a-entry") else {
        return;
    };
    let overlay = PackOverlay::base(&pack);
    let data = GameData::load(&pack).unwrap();
    let renderer = Renderer::load(&data, &overlay).unwrap();
    let files = BattleFiles::load_overlay(&overlay).unwrap();

    let build = || {
        let mut session = encounter_entry_fixture(data.clone(), StepFrames::default()).unwrap();
        session.enable_battles(&files).unwrap();
        ComposeHost::new(session, &data, &overlay, true)
    };
    let mut host = build();
    let mut skip = build();

    let mut report = VerifyReport::new("encounter-8a-entry");
    let mut saw_pre_white = false;
    let mut saw_tick_73_white = false;
    let max_tick = ENCOUNTER_8A_PAIRS.iter().map(|p| p.tick).max().unwrap();

    for step in 1..max_tick {
        let token = host.state.begin_tick(Some(host.session.activity()));
        let skip_token = skip.state.begin_tick(Some(skip.session.activity()));
        if step == 30 {
            let event = host.session.debug_encounter_entry(0x8A);
            let _ = host.state.observe_events(&host.session, &[event]);
            let skip_event = skip.session.debug_encounter_entry(0x8A);
            let _ = skip.state.observe_events(&skip.session, &[skip_event]);
        }
        let frame = host.session.frame(Pad::NEUTRAL);
        let skip_frame = skip.session.frame(Pad::NEUTRAL);
        let _ = host
            .state
            .observe_frame(token, &host.session, frame, &overlay);
        let _ = skip
            .state
            .observe_frame(skip_token, &skip.session, skip_frame, &overlay);
        let tick = step + 1;

        if let Some(load) = host.session.runtime().battle_load_view() {
            assert_eq!(load.start, BattleStart::Encounter(0x8A));
        }

        if tick == 45 {
            let pre = host.compose_checked(
                &renderer,
                &overlay,
                RenderOptions::default(),
                "encounter-8a-pre-white-45",
            );
            assert!(
                rect_has_non_color(&pre, FULL, white_rgb()),
                "tick 45 before encounter-white-first must be non-white"
            );
            saw_pre_white = true;
        }
        if tick == 73 {
            let hold = host.compose_checked(
                &renderer,
                &overlay,
                RenderOptions::default(),
                "encounter-8a-white-before-fade-73",
            );
            assert!(
                frame_is_solid(&hold, FULL, white_rgb()),
                "tick 73 immediately before encounter-fade-first must still be all-white"
            );
            saw_tick_73_white = true;
        }

        for pair in ENCOUNTER_8A_PAIRS.iter().filter(|p| p.tick == tick) {
            let drawn = host.compose_shot(
                &mut skip,
                &renderer,
                &overlay,
                RenderOptions::default(),
                pair,
            );
            match pair.name {
                "encounter-white-first" | "encounter-white-hold" => {
                    assert_eq!(
                        host.state.display().transition().map(Transition::kind),
                        Some(TransitionKind::Screen(0x0EEE)),
                        "{} must come from AboveWindows Screen(0x0EEE)",
                        pair.name
                    );
                }
                "encounter-fade-first" | "encounter-fade-second" => {
                    assert!(host.state.battle_active());
                    assert!(rect_has_non_color(&drawn, FULL, white_rgb()));
                }
                _ => {}
            }
            report.record(pair, verify_pair(pair, &drawn));
        }
    }

    assert!(saw_pre_white && saw_tick_73_white);
    host.assert_unobserved_refused(
        &renderer,
        &overlay,
        RenderOptions::default(),
        "encounter-8a-entry",
    );
    report.finish(ENCOUNTER_8A_PAIRS.len());
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TelepipeMode {
    Towns,
    Message,
    Close,
}

impl TelepipeMode {
    /// Match Field::debug_open_telepipe_towns in psiv-godot/src/debug.rs.
    /// The shell's own neutral frame after acknowledgement starts teardown.
    fn navigate(self, session: &mut Session) {
        let press = |session: &mut Session, button| {
            session.frame(Pad::new(button));
            session.frame(Pad::NEUTRAL);
        };
        for _ in 0..6 {
            if session.camp_view().unwrap().page != CampPage::TravelTowns {
                press(session, Button::Speak);
                continue;
            }
            if self == Self::Towns {
                return;
            }
            press(session, Button::Down);
            press(session, Button::Speak);
            assert_eq!(session.camp_view().unwrap().page, CampPage::TravelReady);
            if self == Self::Close {
                session.frame(Pad::new(Button::Speak));
                let teardown = session.camp_view().unwrap().teardown.as_ref().unwrap();
                assert!(teardown.view().closing.is_none(), "acknowledgement frame");
            }
            return;
        }
        panic!("the TELEPIPE town list never opened");
    }
}

#[test]
fn ship_menu_and_teleport_pairs_compose_through_presentation_state() {
    let Some(pack) = load_retail_pack(PRESENTATION_FILE, "ship-menu-and-teleport") else {
        return;
    };
    let overlay = PackOverlay::base(&pack);
    let data = GameData::load(&pack).unwrap();
    let renderer = Renderer::load(&data, &overlay).unwrap();
    let battle_files = BattleFiles::load_overlay(&overlay).unwrap();

    let mut report = VerifyReport::new("ship-menu-and-teleport");
    report.merge(run_scene_pairs(
        "ship-menu",
        &data,
        &overlay,
        &renderer,
        SceneRun {
            event: 0x800D,
            event_frame: 30,
            use_retail_pace: false,
            enable_battles: false,
        },
        SHIP_MENU_PAIRS,
    ));

    let run_telepipe = |mode: TelepipeMode, pairs: &[PairPin]| -> VerifyReport {
        let build = || {
            let mut session = camp_travel_fixture(data.clone(), StepFrames::default()).unwrap();
            session.enable_battles(&battle_files).unwrap();
            ComposeHost::new(session, &data, &overlay, false)
        };
        let mut host = build();
        let mut skip = build();

        // Two Speak press/release pairs reach the towns. Down and Speak
        // take four more session frames, then acknowledgement takes one.
        let hook_frames = match mode {
            TelepipeMode::Towns => 4,
            TelepipeMode::Message => 8,
            TelepipeMode::Close => 9,
        };
        let mut sub_report = VerifyReport::new("telepipe");
        let max_tick = pairs.iter().map(|p| p.tick).max().unwrap();
        for step in 1..max_tick {
            host.step_debug_camp(&overlay, |session| mode.navigate(session));
            skip.step_debug_camp(&overlay, |session| mode.navigate(session));

            if step == CAMP_TICK {
                if mode == TelepipeMode::Close {
                    let teardown = host.session.camp_view().unwrap().teardown.as_ref().unwrap();
                    assert!(teardown.view().closing.is_some(), "first teardown frame");
                }
                host.compose_once(
                    &renderer,
                    &overlay,
                    RenderOptions::default(),
                    "telepipe open",
                );
            }

            // Tape 36: shot 33 sees teardown step 3 (render 32), shot 40 step 10.
            for pair in pairs.iter().filter(|p| p.tick == step + 1) {
                assert_eq!(
                    u32::from(host.session.main_frame_count()),
                    step + hook_frames,
                    "{} session frames including the tick-30 hook",
                    pair.name
                );
                let drawn = host.compose_shot(
                    &mut skip,
                    &renderer,
                    &overlay,
                    RenderOptions::default(),
                    pair,
                );
                sub_report.record(pair, verify_pair(pair, &drawn));
            }
        }
        assert_eq!(sub_report.checked, pairs.len());
        host.assert_unobserved_refused(&renderer, &overlay, RenderOptions::default(), "telepipe");
        sub_report
    };

    report.merge(run_telepipe(TelepipeMode::Towns, TELEPORT_TOWNS_PAIRS));
    report.merge(run_telepipe(TelepipeMode::Message, TELEPORT_MESSAGE_PAIRS));
    report.merge(run_telepipe(TelepipeMode::Close, TELEPORT_CLOSE_PAIRS));
    report.finish(
        SHIP_MENU_PAIRS.len()
            + TELEPORT_TOWNS_PAIRS.len()
            + TELEPORT_MESSAGE_PAIRS.len()
            + TELEPORT_CLOSE_PAIRS.len(),
    );
}
