//! Whole-frame compose oracle checks for `Event_EclipseTorchUsed` (`$0047`):
//! both white flashes (`#593`), `$070430` standalone `Field_UpdateObjects`,
//! live `$08 -> $4B` plane-B chunk copy (`#676`), and all nine `$338/$3AF`
//! objects across their mapping transitions and exact 32/48/64 clearing
//! boundaries (`#674`, `#675`, `#698`).

use psiv_data::{GameData, PackOverlay};
use psiv_frame::software::{RenderOptions, Renderer};

use crate::compose_verify::{FULL, PairPin, VerifyReport};
use crate::{SceneRun, rect_has_non_color, run_scene_pairs_with, white_rgb};

pub const TORCH_PAIRS: &[PairPin] = &[
    PairPin {
        name: "eclipse-torch-white",
        tick: 159,
        frame: 7355,
        path: "build/certify/oracle/eclipse-torch-white/frame_7355.png",
        sha: "779f77ad9bb3403f7714ccd9996486fa80fa41c4165bce2d6596afc57844f94d",
        rgb_sha: None,
        rect: FULL,
    },
    PairPin {
        name: "eclipse-torch-white-2",
        tick: 200,
        frame: 7396,
        path: "build/certify/oracle/eclipse-torch-white/frame_7396.png",
        sha: "779f77ad9bb3403f7714ccd9996486fa80fa41c4165bce2d6596afc57844f94d",
        rgb_sha: None,
        rect: FULL,
    },
    PairPin {
        name: "eclipse-torch-pass1",
        tick: 243,
        frame: 7447,
        path: "build/certify/oracle/eclipse-torch-white/frame_7447.png",
        sha: "30c674861913f249c374156af212ffa05a58fc23f7268e55beac34052b8e387f",
        rgb_sha: None,
        rect: FULL,
    },
    PairPin {
        name: "eclipse-torch-fast-m1",
        tick: 250,
        frame: 7454,
        path: "build/certify/oracle/eclipse-torch-white/frame_7454.png",
        sha: "180703abba493dc68906e46fbd641677698912315051c25e0bc408fb5f2772ce",
        rgb_sha: None,
        rect: FULL,
    },
    PairPin {
        name: "eclipse-torch-med-m1",
        tick: 254,
        frame: 7458,
        path: "build/certify/oracle/eclipse-torch-white/frame_7458.png",
        sha: "7b63edc33d07547582bcd47a8c4da89d0979c912ca3cceaeb7e8a58419b0970d",
        rgb_sha: None,
        rect: FULL,
    },
    PairPin {
        name: "eclipse-torch-slow-m1",
        tick: 258,
        frame: 7462,
        path: "build/certify/oracle/eclipse-torch-white/frame_7462.png",
        sha: "3255933b806adc73871dc89a3ae04dd297bb82f05817b40a646c1a8a3dc11d11",
        rgb_sha: None,
        rect: FULL,
    },
    PairPin {
        name: "eclipse-torch-fast-last",
        tick: 273,
        frame: 7477,
        path: "build/certify/oracle/eclipse-torch-white/frame_7477.png",
        sha: "a421278d7d5bcfdb7313d4ea834c96589a4d369b3b82b285779c575149644cee",
        rgb_sha: None,
        rect: FULL,
    },
    PairPin {
        name: "eclipse-torch-fast-clear",
        tick: 274,
        frame: 7478,
        path: "build/certify/oracle/eclipse-torch-white/frame_7478.png",
        sha: "76396a9f9b3c5605aded84d8603f78198227859fa64264e1b158f6ea65fed754",
        rgb_sha: None,
        rect: FULL,
    },
    PairPin {
        name: "eclipse-torch-med-last",
        tick: 289,
        frame: 7493,
        path: "build/certify/oracle/eclipse-torch-white/frame_7493.png",
        sha: "f561270ade3deea34b016152762bfed67d58a47cf9ad8f0a3d786a7e7941c675",
        rgb_sha: None,
        rect: FULL,
    },
    PairPin {
        name: "eclipse-torch-med-clear",
        tick: 290,
        frame: 7494,
        path: "build/certify/oracle/eclipse-torch-white/frame_7494.png",
        sha: "146cf0d7960a8bd15d984180b5f89cffb61ef6b2c94dc0fd963f0b763b31634b",
        rgb_sha: None,
        rect: FULL,
    },
    PairPin {
        name: "eclipse-torch-slow-last",
        tick: 305,
        frame: 7509,
        path: "build/certify/oracle/eclipse-torch-white/frame_7509.png",
        sha: "e19807d21b2e519835487a732ed59e2a1117a68ad9618c87fb13a20279b451d5",
        rgb_sha: None,
        rect: FULL,
    },
    PairPin {
        name: "eclipse-torch-all-clear",
        tick: 306,
        frame: 7510,
        path: "build/certify/oracle/eclipse-torch-white/frame_7510.png",
        sha: "4989ffaaaa074057c9799097df13f1919b0b40991b53252d1447542f11c3e8d4",
        rgb_sha: None,
        rect: FULL,
    },
];

const TORCH_POSITIONS: [(i32, i32); 9] = [
    (0xBA0, 0xC0),
    (0xB80, 0xA0),
    (0xBA0, 0xA0),
    (0xBC0, 0xA0),
    (0xB60, 0x80),
    (0xB80, 0x80),
    (0xBA0, 0x80),
    (0xBC0, 0x80),
    (0xBE0, 0x80),
];

fn expected_mappings(tick: u32) -> &'static [(usize, u8)] {
    match tick {
        243 => &[
            (0, 0),
            (1, 0),
            (2, 0),
            (3, 0),
            (4, 0),
            (5, 0),
            (6, 0),
            (7, 0),
            (8, 0),
        ],
        250 => &[
            (0, 1),
            (1, 0),
            (2, 0),
            (3, 0),
            (4, 0),
            (5, 0),
            (6, 0),
            (7, 0),
            (8, 0),
        ],
        254 => &[
            (0, 1),
            (1, 1),
            (2, 1),
            (3, 1),
            (4, 0),
            (5, 0),
            (6, 0),
            (7, 0),
            (8, 0),
        ],
        258 => &[
            (0, 2),
            (1, 1),
            (2, 1),
            (3, 1),
            (4, 1),
            (5, 1),
            (6, 1),
            (7, 1),
            (8, 1),
        ],
        273 => &[
            (0, 3),
            (1, 2),
            (2, 2),
            (3, 2),
            (4, 1),
            (5, 1),
            (6, 1),
            (7, 1),
            (8, 1),
        ],
        274 => &[
            (1, 2),
            (2, 2),
            (3, 2),
            (4, 2),
            (5, 2),
            (6, 2),
            (7, 2),
            (8, 2),
        ],
        289 => &[
            (1, 3),
            (2, 3),
            (3, 3),
            (4, 2),
            (5, 2),
            (6, 2),
            (7, 2),
            (8, 2),
        ],
        290 | 305 => &[(4, 3), (5, 3), (6, 3), (7, 3), (8, 3)],
        306 => &[],
        _ => unreachable!(),
    }
}

pub fn verify_eclipse_torch(
    data: &GameData,
    overlay: &PackOverlay,
    renderer: &Renderer,
) -> VerifyReport {
    // Eclipse Torch (`$47`) produces two white flashes via live CRAM fills at
    // ticks 159 and 200, then copies chunk `$08 -> $4B` and runs `$070430`
    // (pass 1 at tick 243) and 80 `DoMainUpdatesLoop` passes (clearing the
    // three `$338/$3AF` groups at ticks 274, 290, and 306).
    let mut saw_pre_157 = false;
    let mut saw_pre_199 = false;
    let mut saw_white_159 = false;
    let mut saw_white_200 = false;
    let mut saw_torch_ticks = 0usize;
    let mut torch_canvas = psiv_frame::field::FieldCanvas::new();

    let report = run_scene_pairs_with(
        "eclipse-torch-white",
        data,
        overlay,
        renderer,
        SceneRun {
            event: 0x47,
            event_frame: 35,
            use_retail_pace: true,
            enable_battles: false,
        },
        TORCH_PAIRS,
        |tick, host| match tick {
            157 | 199 => {
                let pre = host.compose_checked(
                    renderer,
                    overlay,
                    RenderOptions::default(),
                    "eclipse-torch-pre-flash",
                );
                assert!(
                    rect_has_non_color(&pre, FULL, white_rgb()),
                    "eclipse-torch tick {tick} before flash must be non-white"
                );
                assert!(
                    host.state.cram().words().iter().any(|&w| w != 0x0EEE),
                    "eclipse-torch tick {tick} CRAM must not be all-white before fill"
                );
                if tick == 157 {
                    saw_pre_157 = true;
                } else {
                    saw_pre_199 = true;
                }
            }
            159 | 200 => {
                assert!(
                    host.state.cram().live(),
                    "eclipse-torch tick {tick} white must come from live CRAM"
                );
                assert!(
                    host.state.cram().words().iter().all(|&w| w == 0x0EEE),
                    "eclipse-torch tick {tick} must fill all 64 CRAM words with 0x0EEE"
                );
                assert!(
                    host.state.display().transition().is_none(),
                    "eclipse-torch tick {tick} must not come from a stuck transition cover"
                );
                if tick == 159 {
                    saw_white_159 = true;
                } else {
                    saw_white_200 = true;
                }
            }
            242 => {
                assert_eq!(
                    host.session.runtime().eclipse_torch_objects().count(),
                    0,
                    "tick 242 precedes $070430 and must have no $338 objects yet"
                );
                saw_torch_ticks += 1;
            }
            243 | 250 | 254 | 258 | 273 | 274 | 289 | 290 | 305 | 306 => {
                let expected = expected_mappings(tick);
                let observed: Vec<(usize, i32, i32, Option<u8>)> = host
                    .session
                    .runtime()
                    .eclipse_torch_objects()
                    .map(|o| (o.spawn().slot, o.spawn().x, o.spawn().y, o.mapping()))
                    .collect();
                let want: Vec<(usize, i32, i32, Option<u8>)> = expected
                    .iter()
                    .map(|&(slot, mapping)| {
                        let (x, y) = TORCH_POSITIONS[slot];
                        (slot, x, y, Some(mapping))
                    })
                    .collect();
                assert_eq!(observed, want, "eclipse-torch tick {tick} runtime objects");

                let field = host
                    .state
                    .animated_field(&host.session)
                    .expect("animated field available");
                let viewport = psiv_frame::field::FieldViewport::for_session(&host.session);
                torch_canvas
                    .render_presentation(&field, host.state.visuals(), overlay, viewport)
                    .unwrap_or_else(|err| {
                        panic!("eclipse-torch tick {tick} live presentation failed: {err}")
                    });
                let drawn_slots: Vec<usize> = torch_canvas
                    .sprites()
                    .iter()
                    .filter_map(|sprite| match sprite.object {
                        psiv_frame::field::FieldObject::EclipseTorch(slot) => Some(slot),
                        _ => None,
                    })
                    .collect();
                let want_slots: Vec<usize> = expected.iter().map(|&(slot, _)| slot).collect();
                assert_eq!(
                    drawn_slots, want_slots,
                    "eclipse-torch tick {tick} rendered $338/$3AF sprites"
                );
                saw_torch_ticks += 1;
            }
            _ => {}
        },
    );
    assert!(saw_pre_157 && saw_pre_199 && saw_white_159 && saw_white_200);
    assert_eq!(saw_torch_ticks, 11);
    report
}
