//! The same input-neutral snapshots and pinned frames as the battle
//! fixtures in certify. Render only at observation points and check every
//! pixel, including the bottom row and pixels outside visible windows.

#[path = "support/reference.rs"]
mod reference;

use psiv_compare::{first_mismatch, region_rmse};
use psiv_core::StepFrames;
use psiv_data::{BattleFiles, GameData, PackOverlay};
use psiv_frame::{
    Rect,
    battle::{setup::BattleSetup, stage::Stage},
    surface::Surface,
};
use psiv_runtime::{Pad, RetailPace, Session, scene_fixture};

struct Pin {
    tick: u32,
    frame: u64,
    folder: &'static str,
    sha: &'static str,
    rgb: &'static str,
}

impl Pin {
    fn compare(&self, stage: &Stage) {
        let path = format!(
            "build/certify/oracle/{}/frame_{}.png",
            self.folder, self.frame
        );
        let Some(bytes) = reference::pinned(&path, self.sha) else {
            return;
        };
        let oracle = reference::verify(&bytes, self.frame, self.rgb);
        let full = Rect::new(0, 0, 320, 224);
        let area = reference::region(full);
        let mut surface = Surface::default();
        stage.draw(&mut surface).unwrap();
        let layer = surface.layer();
        layer.covered(full).unwrap();
        let rgb = reference::rgb(&layer);
        assert_eq!(
            first_mismatch(&rgb, &oracle, area).unwrap(),
            None,
            "{} tick {} frame {}",
            self.folder,
            self.tick,
            self.frame
        );
        assert_eq!(region_rmse(&rgb, &oracle, area).unwrap(), 0.0);
        stage.draw(&mut surface).unwrap();
        assert_eq!(surface.layer().rgb(), layer.rgb());
        eprintln!(
            "{} tick {} matched frame {} exactly at 320x224",
            self.folder, self.tick, self.frame
        );
    }
}

const STATUS: &[Pin] = &[
    Pin {
        tick: 200,
        frame: 25000,
        folder: "battle-status",
        sha: "f2037c2e7875ab85125a6ce20f392646bdfadd36ad3f0e7aaf35e24a74956da0",
        rgb: "a183b157cf5b93a2294b9b01b06ef98d2c7c00896bbaebd8e5a06cf7acbf7897",
    },
    Pin {
        tick: 200,
        frame: 25000,
        folder: "battle-status-2",
        sha: "3c0ac9db15083df8b18eb3b3458f91df6b9c76d19b7025782c80bd2a0392421c",
        rgb: "8c8a14acc399e28a160cd55474187f41332332369d9be3c965ffd5c567a18002",
    },
];

const COMMAND: &[Pin] = &[
    Pin {
        tick: 334,
        frame: 25134,
        folder: "battle-windows",
        sha: "b148f45abf5b9e80c779d64b9a7e88fa8f545dd2fbb455aad2df41fd82f95bcb",
        rgb: "a18462cf1c70a393abff3ce9646f9d42a0dd93d8af41e02cae177e83b33cfd13",
    },
    Pin {
        tick: 600,
        frame: 25400,
        folder: "battle-windows",
        sha: "7a6b67ab078e88db3ff9bbbe066a7e2e6070102ff352efc7fea039d16a66bcdc",
        rgb: "6570fc94ec90687aa122eb422ad85b8c20bcba9eb2761a3f6bf09f9c5a16bb93",
    },
];

const FUSION: &[Pin] = &[Pin {
    tick: 758,
    frame: 25560,
    folder: "battle-fusion",
    sha: "b10cb5aa7ce60c6c66eec714cab6de28d4ff85cad7f3a385aaa4cdc589ad8ef8",
    rgb: "6f3b3ad875f0f2bcfb9582f181e403e191ce5aa866c0a01980823bbf9d99bab9",
}];

const ATTACK: &[Pin] = &[
    Pin {
        tick: 139,
        frame: 25370,
        folder: "battle-attack",
        sha: "1a0dc03cd07f2971e151ee0674191e242a00166a560a091bd1beb244121001bd",
        rgb: "f9aff40c21b78482175b7ade2d0859916f7bf70cdccd980114a2fcc21ae86b2b",
    },
    Pin {
        tick: 140,
        frame: 25371,
        folder: "battle-attack",
        sha: "c63ec731c1283def9d3a31cdd345e312443c412b45f5c275807631f2ddca6a79",
        rgb: "3117bbbf9651fdc0a6ba9fe9c9c4a4ed879a7d08d903827dba40ca20f957d3b9",
    },
    Pin {
        tick: 147,
        frame: 25378,
        folder: "battle-attack",
        sha: "756579f187572b75b2c7167894ec20c5e3349b83216f713b58a6208e03a3e5b0",
        rgb: "5a1a99379d47bca0a5e6c9c16bafbc7903346958470e3c8446b524ca6e161a39",
    },
];

const OPENING: &[Pin] = &[
    Pin {
        tick: 590,
        frame: 7876,
        folder: "battle-opening",
        sha: "87735643050c8cf8a1b909f7929cc81b1878fdba0984d180bd6a763e302dc9d6",
        rgb: "e28d6f2a04ff2402637e63ee8a1d8e9922d56dcc36e42041e999b71fa6690119",
    },
    Pin {
        tick: 605,
        frame: 7891,
        folder: "battle-opening",
        sha: "c77a9d11d2bd215eaf568f02841ac6fba64f18381a84841e6e92cf619ed77216",
        rgb: "b394253e47a9fb0de5b45360b56de429b20d02e38e4d4686112a44ff1467b155",
    },
];

const PREEMPTIVE: &[Pin] = &[
    Pin {
        tick: 31,
        frame: 24842,
        folder: "preemptive",
        sha: "9ff2e6a28c1db6252ed427d092fb34ccc25252f637142f6410d6af2abb68c4ab",
        rgb: "d19cd533b1f73a3dfd32f3bc4dcdd27997b69b69e55a50cea8157001141a6f8b",
    },
    Pin {
        tick: 38,
        frame: 24849,
        folder: "preemptive",
        sha: "927d56c45a81141f13035a5989e67715e4904d3babe126263436d659de2c16ca",
        rgb: "4327e9311e85d6c1f681cff6e1474f210eb145e42c26eed89f6e6433e1e7f8c4",
    },
    Pin {
        tick: 39,
        frame: 24850,
        folder: "preemptive",
        sha: "66814df00035fc5969176679b5948d25a5d7fda3268822c08f594a01a57c48bc",
        rgb: "6a3a803b66bf07ee4d0c66b43b62b744b12cdfa4de9306684bd63b69d3469e46",
    },
    Pin {
        tick: 75,
        frame: 24886,
        folder: "preemptive",
        sha: "ce4cc6806cc624604800cf62b498d9e20633aae5b49462b77beacba1683f2926",
        rgb: "0bf24aaf8fee9b246a3a84238f660ee34e591be5765f0d2e61150f1ab7f76cd5",
    },
    Pin {
        tick: 76,
        frame: 24887,
        folder: "preemptive",
        sha: "039cc9b0d05cc0f55bfde5da5e98e0216f2b0997f3414992deb16db1ab30c008",
        rgb: "ff8807e08da2d1cca0d8a6f5942bbdbbe00b2b55f3bc12433a721180a90e323a",
    },
    Pin {
        tick: 83,
        frame: 24894,
        folder: "preemptive",
        sha: "e5c29d8cf7c0df1c4be9ad4a1a2e7ccd8402ab88fd035d35e10c719bb90ae065",
        rgb: "0eacca2eab66a3bbc12fd48427e7f2ad1646a0be48cb9b1f37d4a89301c8e581",
    },
    Pin {
        tick: 86,
        frame: 24897,
        folder: "preemptive",
        sha: "aebd027d26a666dfb791379e326c72213d290ca0e06630385ea1156c9e7a1915",
        rgb: "f93549c0a7b3eab93914aafefc8ff2b45a43065ac23c3cd4ea32930fa7912a8a",
    },
    Pin {
        tick: 89,
        frame: 24900,
        folder: "preemptive",
        sha: "35f64c538781647f4fede4aeb15c23d253e43f4c14ad1173a065a999dd0f6eb5",
        rgb: "320b2346e79cf7bad160b7ba4ba536389316e3b34c45d9b31eacf8e2dfc3146f",
    },
];

fn window(spec: &str, formation: u16, map: Option<u16>, phase: Option<usize>, pins: &[Pin]) {
    let Some(pack) = psiv_testkit::runtime_pack("manifest.json") else {
        return;
    };
    let assets = PackOverlay::base(&pack);
    let data = GameData::load(&pack).unwrap();
    let set = data.dialogue().unwrap();
    let files = BattleFiles::load_overlay(&assets).unwrap();
    let mut stage = Stage::load(&assets, &set).unwrap();
    let mut session = Session::start(data).field().unwrap();
    session.enable_battles(&files).unwrap();
    // Tick 30 installs the fixture immediately before its first loop.
    for _ in 1..30 {
        session.frame(Pad::NEUTRAL);
    }
    let start = session.debug_battle_window(formation, spec);
    assert_eq!(start.fault, None);
    let setup =
        BattleSetup::window_fixture(&files, session.runtime(), formation, map, phase).unwrap();
    stage.begin(&assets, &setup).unwrap();
    stage
        .observe(
            &assets,
            psiv_frame::battle::setup::fixture_frame(start.view.unwrap()),
        )
        .unwrap();
    let mut count = 0;
    for step in 30..pins.last().unwrap().tick {
        let frame = session
            .frame(Pad::NEUTRAL)
            .battle
            .expect("fixture still running");
        assert_eq!(frame.fault, None);
        let view = stage.observe(&assets, frame).unwrap();
        if let Some(pin) = pins.iter().find(|p| p.tick == step + 1) {
            if pin.folder == "battle-attack" {
                assert_eq!(
                    u32::from(view.attacks.first().unwrap().elapsed),
                    pin.tick - 138
                );
            }
            pin.compare(&stage);
            count += 1;
        }
    }
    assert_eq!(count, pins.len());
}

#[test]
fn the_two_status_lineups() {
    for (spec, pin) in [
        (
            "top,blink=3/1,status=2/8,status=1/2,status=3/16",
            &STATUS[0],
        ),
        (
            "top,blink=3/1,status=2/1,status=1/4,status=3/24",
            &STATUS[1],
        ),
    ] {
        window(spec, 0x8a, None, Some(5568), std::slice::from_ref(pin));
    }
}

#[test]
fn the_first_command_strip() {
    window(
        "strip,cursor=1,age=7",
        0x8a,
        None,
        Some(5567),
        &COMMAND[..1],
    );
}

#[test]
fn the_technique_list() {
    window(
        "tech,cursor=0,blink=14/1",
        0x8a,
        None,
        Some(5567),
        &COMMAND[1..],
    );
}

#[test]
fn the_seated_body_after_fusion() {
    window(
        "top,round=defend,blink=21/0",
        0xd2,
        Some(0x81),
        None,
        FUSION,
    );
}

#[test]
fn attacks_change_mapping_and_move_the_target() {
    window("top,timeline=attack", 0x8a, None, Some(419), ATTACK);
}

#[test]
fn the_preemptive_opening_closes_and_the_options_grow() {
    window("preemptive", 0x8a, None, Some(2), PREEMPTIVE);
}

/// Tape 45 keeps the stage prepared at upload. Build once from the first
/// loading frame and keep those clocks through the first battle windows.
#[test]
fn the_scene_battle_keeps_the_loaded_stage() {
    let Some(pack) = psiv_testkit::runtime_pack("manifest.json") else {
        return;
    };
    let assets = PackOverlay::base(&pack);
    let data = GameData::load(&pack).unwrap();
    let set = data.dialogue().unwrap();
    let files = BattleFiles::load_overlay(&assets).unwrap();
    let mut stage = Stage::load(&assets, &set).unwrap();
    let mut session = scene_fixture(data, 0x7d, StepFrames::default())
        .unwrap()
        .unwrap();
    session.enable_battles(&files).unwrap();
    let mut pace = RetailPace::default();
    let mut loads = 0;
    let mut compared = 0;
    for step in 1..OPENING.last().unwrap().tick {
        if step == 30 {
            assert!(session.debug_start_event(0x7d));
        }
        let frame = pace.field_frame(&mut session);
        if let Some(load) = session.runtime().battle_load_view() {
            loads += 1;
            let started = stage
                .enter_load(&assets, load, || {
                    BattleSetup::from_load(&files, session.runtime(), load)
                })
                .unwrap();
            assert_eq!(started, loads == 1);
        }
        if let Some(battle) = frame.battle {
            assert_eq!(battle.fault, None);
            if let Some(start) = battle.started {
                let fresh = stage
                    .start_or_handoff(&assets, start, || {
                        BattleSetup::from_start(&files, session.runtime(), start)
                    })
                    .unwrap();
                assert!(!fresh, "scene battle must hand off the loaded stage");
            }
            stage.observe(&assets, battle).unwrap();
            if let Some(pin) = OPENING.iter().find(|p| p.tick == step + 1) {
                pin.compare(&stage);
                compared += 1;
            }
        }
    }
    assert_eq!(loads, 20);
    assert_eq!(compared, OPENING.len());
}
