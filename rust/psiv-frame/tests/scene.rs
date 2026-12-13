//! Exercise the same scene state the shell ticks, without rendering a node.

use psiv_frame::scene::SceneVisuals;
use psiv_runtime::Activity;

#[test]
fn the_activity_holds_motion_and_animation_together() {
    let mut scene = SceneVisuals::default();
    scene.create_field_object(1, 7, 9, 10, 4);
    scene.walk_object(1, 13, 5, false);
    scene.object_animation(2, 8, 3, 2);
    for activity in [
        Activity::Camp,
        Activity::Battle,
        Activity::Title,
        Activity::Shop,
        Activity::GameOver,
        Activity::Destination,
        Activity::WorldMap,
    ] {
        scene.tick(Some(activity));
        let draws = scene.temporary_draws();
        assert_eq!(draws[&1].destination, Some((10, 4)));
        assert_eq!(draws[&2].frames_left, 2);
        assert_eq!(draws[&2].elapsed, 0);
    }
    for (activity, position, left) in [
        (Some(Activity::Scene), (12, 4), 1),
        (Some(Activity::Dialogue), (13, 4), 0),
        (Some(Activity::Field), (13, 5), 0),
    ] {
        scene.tick(activity);
        assert_eq!(scene.temporary_draws()[&1].destination, Some(position));
        assert_eq!(scene.temporary_draws()[&2].frames_left, left);
    }
    scene.tick(None);
    assert_eq!(scene.temporary_draws()[&1].elapsed, 4);
}

#[test]
fn scene_reset_and_field_reload_have_different_lifetimes() {
    let mut scene = SceneVisuals::default();
    scene.create_field_object(1, 7, 9, 10, 4);
    scene.set_vram_blanked(true);
    scene.set_character_visible(2, false);
    scene.set_character_visible(3, false);
    scene.set_character_visible(3, true);
    assert!(scene.character_visible(3));
    assert!(!scene.character_visible(2));
    scene.set_npc_art_tile(1, 6);
    scene.reset_scene();
    assert!(scene.character_visible(2));
    assert!(scene.scene_sprites_visible(false));
    assert_eq!(scene.npc_art_tile(1), Some(6));
    assert!(scene.temporary_draws().contains_key(&1));
    scene.reload_field_objects();
    assert!(scene.temporary_draws().is_empty());
    assert_eq!(scene.npc_art_tile(1), None);
}

#[test]
fn repeated_draws_and_skipped_draws_reach_the_same_pose() {
    fn cast() -> SceneVisuals {
        let mut scene = SceneVisuals::default();
        scene.create_field_object(1, 7, 9, 0, 0);
        scene.walk_object(1, 2, 4, true);
        scene
    }

    fn pose(scene: &SceneVisuals) -> ((i32, i32), psiv_core::Direction, bool, u64) {
        let actor = &scene.temporary_draws()[&1];
        (
            actor.destination.unwrap(),
            actor.walk_dir.unwrap(),
            actor.is_walking(),
            actor.elapsed,
        )
    }

    let mut drawn = cast();
    let mut skipped = cast();
    for activity in [
        Activity::Scene,
        Activity::Camp,
        Activity::Scene,
        Activity::Field,
    ] {
        drawn.tick(Some(activity));
        skipped.tick(Some(activity));
        let first = pose(&drawn);
        assert_eq!(pose(&drawn), first);
    }
    assert_eq!(pose(&drawn), pose(&skipped));
    assert_eq!(
        pose(&drawn),
        ((2, 4), psiv_core::Direction::Right, false, 3)
    );
}
