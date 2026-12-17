//! Check campaign state and presentation against independently known sandbox events.

use crate::{SandboxPictures, compile_scenes, sandbox_host_at, selectors_from, with_stage};
use std::collections::{BTreeMap, BTreeSet};

use psiv_core::{CharId, GameState, PresentationOp, RetailLocation, RetailSave, SceneOp};
use psiv_data::{DataSceneProgram, GameData};
use psiv_frame::harness::{
    HarnessStepper, LaunchSelectors, MeetingRikaProbe, ShotSchedule, campaign_observation,
    observed_campaign_details, observed_debug_state, observed_play_state, play_observation,
};
use psiv_frame::presenter::PresentationState;
use psiv_runtime::{Button, Pad, RuntimeEvent, Session, SessionStamp};
use serde_json::{Map, Value, json};

const EXCLUDED_KEYS: &[&str] = &[
    "tick",
    "map",
    "cell",
    "scene",
    "leader",
    "followers",
    "money",
    "inventory",
    "cram",
    "poison_flash",
    "battle",
    "text_plane_visible",
];

struct Host {
    assets: SandboxPictures,
    session: Session,
    presenter: PresentationState,
    stepper: HarnessStepper,
}

impl Host {
    fn field(selectors: LaunchSelectors, scenes: Option<&BTreeMap<u16, DataSceneProgram>>) -> Self {
        let (assets, session, presenter) =
            sandbox_host_at(&psiv_testkit::sandbox_pack(), &selectors, scenes);
        let stepper = HarnessStepper::new(selectors, ShotSchedule::Unset);
        Self {
            assets,
            session,
            presenter,
            stepper,
        }
    }

    fn town_at(cell_x: u16, cell_y: u16) -> Self {
        let pack = psiv_testkit::sandbox_pack();
        let data = GameData::load(&pack).expect("sandbox pack loads");
        let mut game = GameState::new();
        game.set_party([Some(CharId(0)), None, None, None, None]);
        let location = RetailLocation {
            world_index: 0,
            map_index_2: 16,
            map_index: 16,
            char_x: cell_x * 16,
            char_y: cell_y * 16,
        };
        let session = Session::start(data)
            .from_save(RetailSave {
                snapshot: game.snapshot(),
                location,
            })
            .expect("sandbox town save boots");
        let (assets, session, presenter) = with_stage(&pack, session);
        let stepper = HarnessStepper::new(LaunchSelectors::default(), ShotSchedule::Unset);
        Self {
            assets,
            session,
            presenter,
            stepper,
        }
    }

    fn step(&mut self, pad: Pad) -> u64 {
        let out = self
            .stepper
            .step(&mut self.session, &mut self.presenter, &self.assets, pad);
        assert!(out.hooks.errors.is_empty(), "{:?}", out.hooks.errors);
        assert!(out.effects.errors.is_empty(), "{:?}", out.effects.errors);
        out.tick
    }

    fn details(&self) -> Map<String, Value> {
        let d = observed_campaign_details(&self.session, &self.presenter)
            .expect("synced campaign details");
        for &key in EXCLUDED_KEYS {
            assert!(!d.contains_key(key), "must exclude `{key}`");
        }
        d
    }

    fn clock(&self) -> (SessionStamp, u16, u64) {
        (
            self.session.state_stamp(),
            self.session.main_frame_count(),
            self.presenter.tick(),
        )
    }
}

#[test]
fn both_hosts_refuse_overlapping_or_unsynced_campaign_observations() {
    let host = Host::field(LaunchSelectors::default(), None);
    let details = host.details();
    assert!(!details.is_empty());
    let mut field = Map::new();
    field.insert("tick".into(), json!(host.presenter.tick()));
    let merged = campaign_observation(&host.session, &host.presenter, field.clone()).unwrap();
    assert_eq!(merged.len(), details.len() + 1);
    assert_eq!(merged["tick"], host.presenter.tick());
    for (key, value) in details {
        for supplied in [value, json!("host replacement")] {
            let mut collision = field.clone();
            collision.insert(key.clone(), supplied);
            let error =
                campaign_observation(&host.session, &host.presenter, collision).unwrap_err();
            assert_eq!(error, format!("overlapping campaign field {key}"));
        }
    }
    let foreign = Host::field(LaunchSelectors::default(), None);
    assert!(campaign_observation(&host.session, &foreign.presenter, field).is_err());
}

#[test]
fn both_hosts_read_the_same_play_state_as_the_completed_frame() {
    let mut host = Host::town_at(8, 4);
    for _ in 0..30 {
        host.step(Pad::NEUTRAL);
    }
    let before = host.clock();
    let state = observed_play_state(&host.session, &host.presenter).unwrap();
    let debug = observed_debug_state(&host.session, &host.presenter).unwrap();
    assert_eq!(state["tick"], debug.tick);
    assert_eq!(state["map"], 0x10);
    assert_eq!(state["cell"], json!([8, 4]));
    assert_eq!(state["scene"], debug.scene_active);
    assert_eq!(state["money"], debug.money);
    assert_eq!(state["inventory"], json!(debug.inventory.as_slice()));
    assert_eq!(state["leader"], debug.leader_sheet);
    assert_eq!(state["followers"], debug.visible_followers);
    assert_eq!(
        state["cram"]["words"],
        json!(host.presenter.cram().words().as_slice())
    );
    for (field, value) in host.details() {
        assert_eq!(state[&field], value);
    }
    for host_field in ["battle", "poison_flash", "text_plane_visible"] {
        assert!(!state.contains_key(host_field));
    }
    assert_eq!(before, host.clock());
    let other = Host::town_at(8, 4);
    assert!(observed_play_state(&other.session, &host.presenter).is_none());
    let _ = host.session.frame(Pad::NEUTRAL);
    assert!(observed_play_state(&host.session, &host.presenter).is_none());
}

#[test]
fn sandbox_field_residents_sheets_baseline_camp_and_exclusions() {
    let selectors = selectors_from(&[("PSIV_DEBUG_SHOT", "/virtual/campaign.png")], &[]);
    let mut host = Host::field(selectors, None);
    assert!(host.session.title().is_none());

    // Field entry starts under a transition. Observe its completion before
    // sending the first menu edge.
    assert_eq!(host.details()["transition"], true);
    for _ in 0..30 {
        host.step(Pad::NEUTRAL);
    }
    let d = host.details();
    // SandboxTown (0x010): residents 0 and 1 ("Guide") plus chest at slot 2 (no sprite).
    assert_eq!(d.get("active_npcs"), Some(&json!([0, 1, 2])));
    assert_eq!(
        d.get("npc_sheets"),
        Some(&json!([{"index": 0, "sheet": "Guide"}, {"index": 1, "sheet": "Guide"}]))
    );
    assert_eq!(
        d.get("chests"),
        Some(&json!([{"flag": 0, "claimed": false, "cell": [15, 5], "open": false}]))
    );
    for (k, v) in [
        ("dialogue", json!(false)),
        ("dialogue_page", Value::Null),
        ("dialogue_choice", Value::Null),
        ("flags", json!([])),
        ("temp_flags", json!([])),
        ("temporary_objects", json!([])),
        ("camp", Value::Null),
        ("shop", Value::Null),
        ("job_board", Value::Null),
        ("destination", Value::Null),
        ("credits", Value::Null),
        ("world", json!(0)),
        ("stepping", json!(false)),
        ("game_over", json!(false)),
        ("transition", json!(false)),
    ] {
        assert_eq!(d.get(k), Some(&v), "field `{k}`");
    }

    host.step(Pad::new(Button::Camp));
    let camp = host.details();
    let menu = camp.get("camp").expect("camp key present");
    assert_eq!(menu["mode"], json!("Root"));
    assert_eq!(menu["root"], json!(0));
    assert_eq!(menu["party"][0]["name"], json!("ROBIN"));
    assert_eq!(menu["party"][0]["hp"], json!(45));
}

#[test]
fn speaking_to_sandbox_resident_reports_dialogue_page_lines_and_ready_lifecycle() {
    // Cell (8, 4) faces Down onto SandboxTown resident 0 at (8, 5) (tree 1, dialogue_id 0).
    let mut host = Host::town_at(8, 4);
    assert_eq!(host.details().get("dialogue"), Some(&json!(false)));
    assert_eq!(host.details().get("dialogue_page"), Some(&Value::Null));

    // Speak opens resident 0's dialogue immediately, not yet ready.
    host.step(Pad::new(Button::Speak));
    let opening = host.details();
    assert_eq!(opening.get("dialogue"), Some(&json!(true)));
    assert_eq!(opening.get("dialogue_choice"), Some(&Value::Null));
    let page = opening.get("dialogue_page").expect("dialogue_page key");
    let keys: BTreeSet<&str> = page
        .as_object()
        .expect("dialogue_page object")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(keys, BTreeSet::from(["end", "lines", "ready", "tree"]));
    assert_eq!(page["tree"], json!(1));
    assert_eq!(page["ready"], json!(false));

    // Step neutral frames until opening and typing finish.
    let mut ready = None;
    for _ in 0..240 {
        host.step(Pad::NEUTRAL);
        let d = host.details();
        if d.get("dialogue_page")
            .is_some_and(|p| p["ready"] == json!(true))
        {
            ready = Some(d);
            break;
        }
    }
    let ready = ready.expect("resident 0 dialogue must reach ready state");
    assert_eq!(ready.get("dialogue"), Some(&json!(true)));
    assert_eq!(ready.get("dialogue_choice"), Some(&Value::Null));
    assert_eq!(
        ready.get("dialogue_page"),
        Some(&json!({
            "tree": 1,
            "lines": ["Welcome to PSIV Sandbox!", "No cartridge assets loaded."],
            "end": "Some(End)",
            "ready": true,
        }))
    );

    // Speak once on the ready page dismisses the window.
    host.step(Pad::new(Button::Speak));
    let closed = host.details();
    assert_eq!(closed.get("dialogue"), Some(&json!(false)));
    assert_eq!(closed.get("dialogue_page"), Some(&Value::Null));
}

#[test]
fn synthetic_scene_reports_flags_temp_flags_resident_despawn_and_temporary_objects() {
    let mod_scenes = compile_scenes(&[
        "scene 0x7F30\ntarget_map 0x010\nset_flag event:0x05\nset_flag event:0x37\n\
         set_flag temp:0x04\nset_flag town:3\ndespawn_npc 1\nwait 4\nend\n",
    ]);
    let selectors = selectors_from(&[("PSIV_DEBUG_EVENT", "0x7F30")], &[]);
    let mut host = Host::field(selectors, Some(&mod_scenes));

    // Tick 30 installs scene 0x7F30 before its first script writes run.
    for tick in 1..=30 {
        assert_eq!(host.step(Pad::NEUTRAL), tick);
    }
    let at30 = host.details();
    assert_eq!(at30.get("flags"), Some(&json!([])));
    assert_eq!(at30.get("temp_flags"), Some(&json!([])));
    assert_eq!(at30.get("active_npcs"), Some(&json!([0, 1, 2])));

    // Tick 31 writes flags (town:3 excluded from event/temp), despawns resident 1, waits 4.
    assert_eq!(host.step(Pad::NEUTRAL), 31);
    assert!(host.session.runtime().scene_active());
    let at31 = host.details();
    assert_eq!(at31.get("flags"), Some(&json!([0x05, 0x37])));
    assert_eq!(at31.get("temp_flags"), Some(&json!([0x04])));
    assert_eq!(at31.get("active_npcs"), Some(&json!([0, 2])));
    assert_eq!(at31.get("temporary_objects"), Some(&json!([])));

    // Observe a persistent walking temporary object (slot 7) and 2-frame animation (slot 9).
    let ops = [
        SceneOp::CreateFieldObject {
            slot: 7,
            object_id: 0x0188,
            art_tile: 0x03A5,
            x: 480,
            y: 174,
        },
        SceneOp::Presentation(PresentationOp::WalkObject {
            slot: 7,
            x: 480,
            y: 178,
            y_first: true,
        }),
        SceneOp::ObjectAnimation {
            slot: 9,
            object_id: 0x02BC,
            art_tile: 0x0100,
            frames: 2,
        },
    ];
    let events: Vec<_> = ops
        .into_iter()
        .map(|op| RuntimeEvent::ScenePresentation {
            op,
            panel_dialogue_mode: false,
        })
        .collect();
    let effects = host.presenter.observe_events(&host.session, &events);
    assert!(effects.errors.is_empty(), "{:?}", effects.errors);
    assert!(observed_campaign_details(&host.session, &host.presenter).is_none());

    // Tick 32: slot 7 walks 2 px in Y (174 -> 176); slot 9 has 1 frame left.
    assert_eq!(host.step(Pad::NEUTRAL), 32);
    assert_eq!(
        host.details().get("temporary_objects"),
        Some(&json!([
            {"slot": 7, "id": 0x0188, "elapsed": 1, "position": [480, 176]},
            {"slot": 9, "id": 0x02BC, "elapsed": 1, "position": null},
        ]))
    );

    // Tick 33: slot 7 arrives at (480, 178); expired slot 9 is omitted.
    assert_eq!(host.step(Pad::NEUTRAL), 33);
    assert_eq!(
        host.details().get("temporary_objects"),
        Some(&json!([{"slot": 7, "id": 0x0188, "elapsed": 2, "position": [480, 178]}]))
    );

    // Ticks 34..=35 end the scene, rebuilding `npc_sheets` without resident 1.
    for tick in 34..=35 {
        assert_eq!(host.step(Pad::NEUTRAL), tick);
        assert_eq!(host.session.runtime().scene_active(), tick < 35);
    }
    let after = host.details();
    assert_eq!(after.get("active_npcs"), Some(&json!([0, 2])));
    assert_eq!(
        after.get("npc_sheets"),
        Some(&json!([{"index": 0, "sheet": "Guide"}]))
    );
    assert_eq!(after.get("flags"), Some(&json!([0x05, 0x37])));
    assert_eq!(after.get("temp_flags"), Some(&json!([0x04])));
    assert_eq!(
        after.get("temporary_objects"),
        Some(&json!([{"slot": 7, "id": 0x0188, "elapsed": 4, "position": [480, 178]}]))
    );
}

#[test]
fn the_meeting_probe_reports_only_the_first_dismissible_frame_and_a_synced_upload() {
    let mut host = Host::town_at(8, 4);
    let mut probe = MeetingRikaProbe::default();
    let mut ready = None;
    for tick in 1..=240 {
        host.step(if tick == 1 {
            Pad::new(Button::Speak)
        } else {
            Pad::NEUTRAL
        });
        let labels = probe.observe(&host.session, &host.presenter).unwrap();
        let page = host.details()["dialogue_page"].clone();
        if page["ready"] == true && ready.is_none() {
            assert_eq!(labels, ["dialogue-001"]);
            ready = Some(tick);
            let report =
                play_observation(&host.session, &host.presenter, true, false, None).unwrap();
            assert_eq!(report["tick"], tick);
            assert_eq!(report["dialogue_page"], page);
            assert_eq!(report["poison_flash"], true);
            assert_eq!(report["text_plane_visible"], false);
            assert_eq!(report["scene"], host.session.runtime().scene_active());
            assert!(report["battle"].is_null());
            assert!(
                play_observation(&host.session, &host.presenter, false, true, Some(json!({})))
                    .is_none()
            );
        } else {
            assert!(labels.is_empty(), "unexpected checkpoint at tick {tick}");
        }
    }
    assert!(ready.is_some_and(|tick| tick > 1 && tick < 240));
    assert!(probe.observe(&host.session, &host.presenter).is_err());
    let mut other = Host::town_at(8, 4);
    for _ in 0..241 {
        other.step(Pad::NEUTRAL);
    }
    assert!(probe.observe(&other.session, &other.presenter).is_err());
    assert!(play_observation(&host.session, &other.presenter, false, false, None).is_none());
    host.step(Pad::NEUTRAL);
    host.step(Pad::NEUTRAL);
    assert!(probe.observe(&host.session, &host.presenter).is_err());
}

#[test]
fn only_a_still_visible_holt_exit_on_its_twentieth_frame_is_captured() {
    for (id, frames) in [(0x194, 25), (0x194, 20), (0x193, 25)] {
        // Use the ordinary field object clock. The initial field transition
        // does not advance temporary objects, unlike a scene's wait.
        let scenes = compile_scenes(&["scene 0x7F30\ntarget_map 0x010\nwait 64\nend\n"]);
        let selectors = selectors_from(&[("PSIV_DEBUG_EVENT", "0x7F30")], &[]);
        let mut host = Host::field(selectors, Some(&scenes));
        let mut probe = MeetingRikaProbe::default();
        for _ in 1..=31 {
            host.step(Pad::NEUTRAL);
            assert!(
                probe
                    .observe(&host.session, &host.presenter)
                    .unwrap()
                    .is_empty()
            );
        }
        assert!(host.session.runtime().scene_active());
        let effects = host.presenter.observe_events(
            &host.session,
            &[RuntimeEvent::ScenePresentation {
                op: SceneOp::ObjectAnimation {
                    slot: 1,
                    object_id: id,
                    art_tile: 0x100,
                    frames,
                },
                panel_dialogue_mode: false,
            }],
        );
        assert!(effects.errors.is_empty());
        for tick in 1..=26 {
            host.step(Pad::NEUTRAL);
            let labels = probe.observe(&host.session, &host.presenter).unwrap();
            if id == 0x194 && frames == 25 && tick == 20 {
                assert_eq!(labels, ["holt-exit"]);
                assert_eq!(host.details()["temporary_objects"][0]["elapsed"], tick);
            } else {
                assert!(labels.is_empty(), "unexpected object at tick {tick}");
            }
        }
        assert!(!probe.complete());
    }
}

#[test]
fn rejects_foreign_mid_tick_and_skipped_sessions_without_mutating_state() {
    let selectors = selectors_from(&[("PSIV_DEBUG_SHOT", "/virtual/sync.png")], &[]);
    let mut host = Host::field(selectors.clone(), None);
    let other = Host::field(selectors, None);
    let unattached = PresentationState::default();

    let before = host.clock();
    let debug_before = observed_debug_state(&host.session, &host.presenter).expect("debug state");

    // Repeated reads are idempotent and never mutate session or presenter state.
    let first = host.details();
    assert_eq!(host.details(), first);
    assert_eq!(host.clock(), before);
    assert_eq!(
        observed_debug_state(&host.session, &host.presenter),
        Some(debug_before)
    );

    // Unattached presenter and foreign session are rejected without mutation.
    assert!(observed_campaign_details(&host.session, &unattached).is_none());
    let other_before = other.clock();
    assert!(observed_campaign_details(&other.session, &host.presenter).is_none());
    assert_eq!(other.clock(), other_before);
    assert_eq!(host.clock(), before);

    // Mid-tick (after begin_tick, before observe_frame) is rejected, then synced again.
    let token = host.presenter.begin_tick(Some(host.session.activity()));
    assert!(observed_campaign_details(&host.session, &host.presenter).is_none());
    let frame = host.session.frame(Pad::NEUTRAL);
    assert!(observed_campaign_details(&host.session, &host.presenter).is_none());
    let effects = host
        .presenter
        .observe_frame(token, &host.session, frame, &host.assets);
    assert!(effects.errors.is_empty(), "{:?}", effects.errors);
    assert!(observed_campaign_details(&host.session, &host.presenter).is_some());

    // A skipped (unobserved) session frame invalidates observation without mutation.
    let _ = host.session.frame(Pad::NEUTRAL);
    let skipped = host.clock();
    assert!(observed_campaign_details(&host.session, &host.presenter).is_none());
    assert_eq!(host.clock(), skipped);
}
