use super::*;

use psiv_core::Flag;
use psiv_data::{
    AspectMode, DataActorChunkWrite, DataActorRef, DataSceneOp, DataSceneProgram, GraphicsSettings,
};
use psiv_frame::presenter::HostEffects;
use psiv_frame::viewport::{BASE_HEIGHT, BASE_WIDTH};
use psiv_runtime::BattleStart;

/// `RunEvent_BasementContainers` (`TRIGGERS[0x08]`): fires `EventIndex(0x000C)`
/// unconditionally while `EventFlag 0x0D` is clear.
const SCENE_TRIGGER: u8 = 0x08;
const SCENE_EVENT: u16 = 0x000C;
const GUARD_FLAG: u16 = 0x0D;
const POST_BATTLE_FLAG: u16 = 0x0E;
const POST_BATTLE_WAIT_TICKS: usize = 10;

const SCENE_BATTLE_SCRIPT: &str = "\
scene 0x000C
set_flag event:0x0D
start_battle 0
set_flag event:0x0E
wait 10
end
";

struct World {
    assets: SandboxPictures,
    session: Session,
    state: PresentationState,
}

impl World {
    fn scene(pack: &std::path::Path) -> Self {
        Self::scene_with(
            pack,
            parse_scene_script(SCENE_BATTLE_SCRIPT).unwrap(),
            |_| {},
        )
    }

    fn scene_with(
        pack: &std::path::Path,
        program: DataSceneProgram,
        edit_map: impl FnOnce(&mut Value),
    ) -> Self {
        copy_dir(&psiv_testkit::sandbox_pack(), pack);
        let map_path = pack.join("maps/010_SandboxTown.json");
        let mut map: Value = serde_json::from_slice(&std::fs::read(&map_path).unwrap()).unwrap();
        map["events"] = json!([SCENE_TRIGGER]);
        edit_map(&mut map);
        std::fs::write(&map_path, serde_json::to_vec(&map).unwrap()).unwrap();

        // Use the ordinary sandbox encounter as the scene's event battle.
        let path = pack.join("battle/formations.json");
        let mut table: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let mut boss = table["formations"][0].clone();
        boss.as_object_mut().unwrap().remove("id");
        boss["event_battle_index"] = json!(0);
        boss["run_chance"] = json!(0);
        table["boss_formation_count"] = json!(1);
        table["boss_formations"] = json!([boss]);
        std::fs::write(&path, serde_json::to_vec(&table).unwrap()).unwrap();

        let (_, assets, session, _, mut state) =
            sandbox_at(pack, true, BTreeMap::from([(SCENE_EVENT, program)]));
        let _ = state.enter_field(&session);
        Self {
            assets,
            session,
            state,
        }
    }

    fn step_allowing_errors(&mut self, pad: Pad) -> (Vec<RuntimeEvent>, HostEffects) {
        let token = self.state.begin_tick(Some(self.session.activity()));
        let frame = self.session.frame(pad);
        let events = frame.events.clone();
        let mut fx = self
            .state
            .observe_frame(token, &self.session, frame, &self.assets);
        self.state.recover_failed_battle(&mut self.session, &mut fx);
        assert_eq!(fx.letterbox, self.state.letterbox());
        (events, fx)
    }

    fn step(&mut self, pad: Pad) -> (Vec<RuntimeEvent>, HostEffects) {
        let (events, fx) = self.step_allowing_errors(pad);
        assert!(fx.errors.is_empty(), "{:?}", fx.errors);
        (events, fx)
    }

    fn check(&self, cinema: bool, expandable: bool) {
        let settings = GraphicsSettings {
            aspect_mode: AspectMode::Stretch,
            ..Default::default()
        };
        let plan = self
            .state
            .viewport_plan(Some(&self.session), &settings, (1280.0, 800.0));
        assert_eq!(plan.aperture(), (BASE_WIDTH, BASE_HEIGHT));
        assert_eq!(self.state.letterbox(), cinema);
        assert_eq!(
            plan.mask_enabled, cinema,
            "only cinema forces bars under Stretch"
        );
        assert_eq!(plan.is_full_field, expandable);
        assert_eq!(self.state.can_expand_field(&self.session), expandable);
        if !expandable {
            assert!(!self.state.can_interpolate_camera(&self.session));
        }
    }

    fn enter_battle(&mut self, scene: bool) {
        let (mut entered, mut loading, mut started) = (false, false, false);
        for _ in 0..240 {
            let (events, _) = self.step(Pad::NEUTRAL);
            assert_eq!(self.session.runtime().scene_active(), scene);
            entered |= events
                .iter()
                .any(|e| matches!(e, RuntimeEvent::EventBattleEntered { index: 0, .. }));
            started |= events
                .iter()
                .any(|e| matches!(e, RuntimeEvent::SceneBattleStarted { index: 0, .. }));
            loading |= self.state.stage().loading();
            if scene {
                assert!(
                    !self
                        .session
                        .runtime()
                        .game()
                        .is_set(Flag::event(POST_BATTLE_FLAG))
                );
                self.check(true, false);
            } else if self.state.stage().loading() {
                self.check(false, false);
            } else {
                assert!(!self.state.letterbox());
            }
            if self.session.battle_active()
                && self.state.battle_active()
                && !self.state.stage().loading()
            {
                assert!(loading);
                assert_eq!((entered, started), (scene, scene));
                if scene {
                    assert!(
                        self.session
                            .runtime()
                            .game()
                            .is_set(Flag::event(GUARD_FLAG))
                    );
                    assert_eq!(
                        self.session.battle_identity().map(|id| id.start),
                        Some(BattleStart::EventBattle(0))
                    );
                }
                self.check(scene, false);
                return;
            }
        }
        panic!("battle did not finish loading");
    }

    fn close(&mut self, abort: bool, scene: bool) {
        if abort {
            self.session.abort_battle();
        }
        for tick in 0..1200 {
            let pad = match self.state.stage().view() {
                Some(view) if !abort && tick % 2 == 0 => {
                    Pad::new(if view.ready && view.cursor != 2 {
                        Button::Up
                    } else {
                        Button::Speak
                    })
                }
                _ => Pad::NEUTRAL,
            };
            let (events, fx) = self.step(pad);
            if fx.battle.closed {
                assert!(!self.session.battle_active() && !self.state.battle_active());
                assert!(!events.contains(&RuntimeEvent::SceneEnded));
                assert_eq!(self.session.runtime().scene_active(), scene);
                assert_eq!(
                    fx.letterbox, scene,
                    "battle close must preserve the active scene's aperture"
                );
                self.check(scene, !scene);
                return;
            }
            assert!(!abort, "abort must close the stage on the next step");
            self.check(scene, false);
        }
        panic!("battle did not close via RUN");
    }
}

fn scene_battle(abort: bool) {
    let dir = psiv_testkit::scratch_dir("presenter-scene-battle");
    let mut world = World::scene(dir.path());
    world.check(false, true);
    assert!(!world.session.runtime().scene_active());
    let (events, _) = world.step(Pad::NEUTRAL);
    assert!(
        events.contains(&RuntimeEvent::SceneStarted {
            trigger: SCENE_TRIGGER
        }),
        "{events:?}"
    );
    assert!(world.session.runtime().scene_active());
    world.check(true, false);
    world.enter_battle(true);
    world.close(abort, true);
    for ticks in 0..60 {
        let (events, _) = world.step(Pad::NEUTRAL);
        if events.contains(&RuntimeEvent::SceneEnded) {
            assert!(
                world
                    .session
                    .runtime()
                    .game()
                    .is_set(Flag::event(POST_BATTLE_FLAG))
            );
            assert!(ticks >= POST_BATTLE_WAIT_TICKS);
            assert!(!world.session.runtime().scene_active());
            world.check(false, true);
            assert!(world.state.can_interpolate_camera(&world.session));
            return;
        }
        assert!(world.session.runtime().scene_active());
        world.check(true, false);
    }
    panic!("resumed scene did not emit SceneEnded");
}

#[test]
fn scene_event_battle_close_keeps_retail_aperture_until_scene_ended() {
    scene_battle(false);
}

#[test]
fn aborted_scene_event_battle_keeps_retail_aperture_until_scene_ended() {
    scene_battle(true);
}

#[test]
fn ordinary_non_scene_battle_close_expands_field_immediately() {
    let (assets, session, state) = free_field();
    let mut world = World {
        assets,
        session,
        state,
    };
    world.check(false, true);
    let entry = world.session.debug_encounter_entry(0x0000);
    let _ = world.state.observe_events(&world.session, &[entry]);
    world.enter_battle(false);
    world.close(false, false);
    assert!(world.state.can_interpolate_camera(&world.session));
    let frame = world.session.debug_battle(0);
    let fx = world
        .state
        .observe_battle_frame(&world.assets, &world.session, frame);
    assert!(fx.errors.is_empty(), "{:?}", fx.errors);
    assert!(world.session.battle_active() && world.state.battle_active());
    world.check(false, false);
    world.close(true, false);
    assert!(world.state.can_interpolate_camera(&world.session));
}

#[test]
fn post_battle_scene_fault_releases_preserved_retail_aperture() {
    let dir = psiv_testkit::scratch_dir("presenter-scene-fault");
    let mut program = parse_scene_script(SCENE_BATTLE_SCRIPT).unwrap();
    program.target_map = Some(0x010);
    program.ops.insert(
        3,
        DataSceneOp::WriteActorMapChunks {
            actor: DataActorRef::PartyMember { slot: 0 },
            chunks: vec![DataActorChunkWrite {
                dx: 8000,
                dy: 8000,
                chunk_id: 0,
            }],
        },
    );
    let mut world = World::scene_with(dir.path(), program, |map| {
        map["patch_tiles"] = json!({
            "png": "maps/010_SandboxTown.png",
            "png_over": "maps/010_SandboxTown.png",
            "tile_pixels": 32,
            "count": 1,
            "tiles": [{"index": 0, "x": 0, "chunk_id": 0}]
        });
    });
    let (events, _) = world.step(Pad::NEUTRAL);
    assert!(
        events.contains(&RuntimeEvent::SceneStarted {
            trigger: SCENE_TRIGGER
        }),
        "{events:?}"
    );
    world.enter_battle(true);
    world.close(false, true);

    for _ in 0..20 {
        let (events, fx) = world.step_allowing_errors(Pad::NEUTRAL);
        if events
            .iter()
            .any(|event| matches!(event, RuntimeEvent::SceneFaulted { .. }))
        {
            assert!(!events.contains(&RuntimeEvent::SceneEnded));
            assert!(!world.session.runtime().scene_active());
            assert!(!fx.errors.is_empty());
            world.check(false, true);
            assert!(world.state.can_interpolate_camera(&world.session));
            return;
        }
    }
    panic!("post-battle scene did not emit SceneFaulted");
}
