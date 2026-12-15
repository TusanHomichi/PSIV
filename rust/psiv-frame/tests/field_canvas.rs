//! Contract, caching, viewport and negative-control tests for [`FieldCanvas`]
//! against the committed MIT sandbox pack (no ROM, no private local assets).
//!
//! * `fixture` -- shared sandbox builders and RGBA PNG test helper;
//! * `viewport` -- widescreen guard, wrapping seam, clipping and aliasing tests;
//! * `presentation` — live scene draws and strict coverage controls.
//! * `rewritten_clock` — shared simulation-step rewritten NPC playback latching.
//! * `strips` — baked RGBA, unlined and indexed sprite strip rules and cache invalidation.
//! * `invalidation` -- CRAM dirty, sprite order, hot-reload and overlay tests.
//! * `memory_bounds` -- 4096x4096 tiling, incompressible windows, cycle/strip eviction.
//! * `budget_regressions` -- tight belt ceilings, sparse belt reuse, error eviction, reload filtering.
//! * `inspect` -- read-only live sheet/placement/occlusion inspection adapter.

use psiv_data::PackOverlay;
use psiv_frame::animation::FieldAnimation;
use psiv_frame::field::{FieldCanvas, FieldRender, FieldViewport};
use psiv_frame::scene::SceneVisuals;
use psiv_frame::software::Unsupported;
use psiv_frame::{HEIGHT, WIDTH};
use psiv_runtime::{Button, Pad, RuntimeEvent};

#[path = "support/sprite_lines.rs"]
mod sprite_lines;

#[path = "support/png.rs"]
mod png_support;
#[path = "support/sandbox.rs"]
mod sandbox;

#[path = "field_canvas/budget_regressions.rs"]
mod budget_regressions;
#[path = "field_canvas/fixture.rs"]
mod fixture;
#[path = "field_canvas/inspect.rs"]
mod inspect;
#[path = "field_canvas/invalidation.rs"]
mod invalidation;
#[path = "field_canvas/memory_bounds.rs"]
mod memory_bounds;
#[path = "field_canvas/presentation.rs"]
mod presentation;
#[path = "field_canvas/rewritten_clock.rs"]
mod rewritten_clock;
#[path = "field_canvas/strips.rs"]
mod strips;
#[path = "field_canvas/viewport.rs"]
mod viewport;

use fixture::NATIVE_RECT;
use sandbox::field;

#[test]
fn native_field_canvas_matches_field_layer_and_reuses_stationary_and_base_caches() {
    let pack = psiv_testkit::sandbox_pack();
    let overlay = PackOverlay::base(&pack);
    let mut session = field(&pack);
    let mut animation = FieldAnimation::default();
    let mut scene = SceneVisuals::default();
    let mut canvas = FieldCanvas::new();

    let entered = animation.enter_field(&session);
    let vp = FieldViewport::for_session(&session);
    let first = canvas
        .render_observed(&entered, &overlay, vp)
        .expect("initial observed field renders");
    assert_eq!(
        first,
        FieldRender {
            viewport: vp,
            redrawn: true
        }
    );
    let expected = entered
        .field_layer(&overlay)
        .expect("reference field_layer");
    assert_eq!(canvas.to_layer().as_ref(), Some(&expected));
    assert_eq!(canvas.rgb(), expected.rgb());
    assert_eq!(canvas.rgba().len(), WIDTH * HEIGHT * 4);
    assert_eq!(canvas.map_size(), Some((WIDTH, HEIGHT)));
    canvas
        .covered(NATIVE_RECT)
        .expect("sandbox town fully covered");
    for y in [0, 80, 223] {
        for x in [0, 160, 319] {
            let rgb = expected.pixel(x, y).unwrap();
            assert_eq!(canvas.pixel_rgba(x, y), Some([rgb[0], rgb[1], rgb[2], 255]));
        }
    }
    let s1 = canvas.stats();
    assert_eq!(s1.cached_map_id, Some(0x10));
    assert_eq!(s1.map_decodes, 1);
    assert!(s1.strip_decodes >= 1);
    assert_eq!(s1.base_redraws, 1);
    assert_eq!(s1.frame_redraws, 1);
    assert_eq!(s1.frame_reuses, 0);

    // Stationary repeated draw: zero pixel work, zero decodes, redrawn == false.
    let second = canvas
        .render_observed(&entered, &overlay, vp)
        .expect("stationary render");
    assert_eq!(
        second,
        FieldRender {
            viewport: vp,
            redrawn: false
        }
    );
    let s2 = canvas.stats();
    assert_eq!(s2.map_decodes, s1.map_decodes);
    assert_eq!(s2.strip_decodes, s1.strip_decodes);
    assert_eq!(s2.base_redraws, s1.base_redraws);
    assert_eq!(s2.frame_redraws, s1.frame_redraws);
    assert_eq!(s2.frame_reuses, 1);
    assert_eq!(canvas.to_layer().as_ref(), Some(&expected));

    // Walk right so the leader moves/animates on the same stationary camera:
    // base cache hits (no map decode, no base redraw), only sprites re-composite.
    let mut moved_once = false;
    for _ in 0..8 {
        animation.begin_tick(&mut scene, Some(session.activity()));
        let frame = session.frame(Pad::new(Button::Right));
        let observed = animation.observe(&session, &frame).expect("field");
        let vp_now = FieldViewport::for_session(&session);
        assert_eq!(vp_now, vp, "sandbox town camera stays at (0,0)");
        let out = canvas
            .render_observed(&observed, &overlay, vp_now)
            .expect("walking render");
        let reference = observed.field_layer(&overlay).expect("reference");
        assert_eq!(canvas.to_layer().as_ref(), Some(&reference));
        if out.redrawn {
            moved_once = true;
        }
    }
    assert!(moved_once, "walking must redraw sprites");
    let s3 = canvas.stats();
    assert_eq!(
        s3.map_decodes, s1.map_decodes,
        "no full-map decode while walking"
    );
    assert_eq!(
        s3.strip_decodes, s1.strip_decodes,
        "no strip decode while walking"
    );
    assert_eq!(
        s3.base_redraws, s1.base_redraws,
        "stationary camera reuses base viewport"
    );
    assert!(s3.frame_redraws > s1.frame_redraws);
}

#[test]
fn observed_with_scene_matches_field_layer_and_preserves_scene_refusals() {
    let pack = psiv_testkit::sandbox_pack();
    let overlay = PackOverlay::base(&pack);
    let session = field(&pack);
    let mut animation = FieldAnimation::default();
    let mut scene = SceneVisuals::default();
    let mut canvas = FieldCanvas::new();
    let vp = FieldViewport::for_session(&session);

    let entered = animation.enter_field(&session);
    let first = canvas
        .render_observed_with_scene(&entered, &scene, &overlay, vp)
        .expect("observed field with clean SceneVisuals renders");
    assert!(first.redrawn);
    assert_eq!(
        canvas.to_layer().as_ref(),
        Some(&entered.field_layer_with_scene(&scene, &overlay).unwrap())
    );
    let reuse = canvas
        .render_observed_with_scene(&entered, &scene, &overlay, vp)
        .expect("stationary scene render reuses frame");
    assert!(!reuse.redrawn);

    // Negative control: retained character visibility hide is strictly refused
    // and clears the presented frame.
    let leader_id = session.runtime().game().party_members()[0].0;
    scene.set_character_visible(leader_id, false);
    assert_eq!(
        canvas.render_observed_with_scene(&entered, &scene, &overlay, vp),
        Err(Unsupported::Overlay(
            "a retained scene character visibility hide"
        ))
    );
    assert_eq!(canvas.viewport(), None);
    assert!(canvas.rgba().is_empty());

    // Negative control: faulted scene is strictly refused.
    scene.set_character_visible(leader_id, true);
    animation.event(
        session.runtime(),
        &RuntimeEvent::SceneFaulted {
            fault: psiv_core::SceneFault::BadWrite,
        },
    );
    let faulted = animation.sample(&session, None);
    assert_eq!(
        canvas.render_observed_with_scene(&faulted, &scene, &overlay, vp),
        Err(Unsupported::Overlay(
            "a faulted scene with retained visibility"
        ))
    );
    assert_eq!(canvas.viewport(), None);
}
