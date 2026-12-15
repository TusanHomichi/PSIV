use super::*;
use crate::live_planes::{
    live_plane_textures_are_clear, snapshot_live_planes, sync_live_planes_in_world,
};
use std::fs;
use std::path::Path;

use bevy::input::keyboard::{Key, KeyboardInput, NativeKey};
use bevy::input::{ButtonState, InputPlugin};
use bevy::time::{TimePlugin, TimeUpdateStrategy};
use kit_bevy_host::{KeyboardEdgeFeeder, create_rgb_upload_image};
use psiv_core::{Direction, Input};
use psiv_runtime::{
    BattleFrame, Button, Frame as RuntimeFrame, RuntimeEvent, TitleFailure, TitleFrame,
};

fn unique_scratch(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "psiv-bevy-session-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock")
            .as_nanos()
    ))
}

fn build_non_gpu_app(resource: PsivSessionResource) -> App {
    let mut app = App::new();
    app.add_plugins((TimePlugin, InputPlugin))
        .insert_resource(Time::<Fixed>::from_hz(60.0))
        .insert_resource(TimeUpdateStrategy::FixedTimesteps(0))
        .init_resource::<Assets<Image>>()
        .insert_resource(resource)
        .add_systems(FixedUpdate, step_session_system)
        .add_systems(Update, sync_frame_texture_system);
    install_sprite_display(
        &mut app,
        NonZeroU32::new(WIDTH as u32).unwrap(),
        NonZeroU32::new(HEIGHT as u32).unwrap(),
    )
    .unwrap();
    app
}

fn assert_repeated_draws_stable(app: &mut App) {
    let (before_clock, before_uploads, before_invalidations, first) = {
        let mut state = app.world_mut().resource_mut::<PsivSessionResource>();
        let clock = state.clock();
        let uploads = state.render_uploads();
        let invalidations = state.cache_invalidations();
        let cold_first = state.compose_expected_frame().unwrap();
        let cold_second = state.compose_expected_frame().unwrap();
        let warm_first = state.compose_warm_frame().unwrap();
        let warm_second = state.compose_warm_frame().unwrap();
        cold_first.covered(FULL_RECT).unwrap();
        assert_eq!(
            cold_first, cold_second,
            "repeated cold compose_expected_frame diverged"
        );
        assert_eq!(
            cold_first, warm_first,
            "warm compose_warm_frame diverged from cold compose_expected_frame"
        );
        assert_eq!(
            warm_first, warm_second,
            "repeated warm compose_warm_frame diverged"
        );
        assert_eq!(state.clock(), clock, "repeated draw advanced clock");
        assert_eq!(state.presenter().tick(), clock.animation_tick);
        assert_eq!(
            state.cache_invalidations(),
            invalidations,
            "repeated clean compose unexpectedly invalidated caches"
        );
        assert!(state.caches_warm());
        if let Some(uploaded) = state.last_rendered_frame() {
            assert_eq!(uploaded, &cold_first);
        }
        (clock, uploads, invalidations, cold_first)
    };

    for _ in 0..3 {
        app.update();
        let mut state = app.world_mut().resource_mut::<PsivSessionResource>();
        assert_eq!(
            state.clock(),
            before_clock,
            "zero-step Update advanced clock"
        );
        assert_eq!(
            state.render_uploads(),
            before_uploads,
            "clean repeated Update triggered redundant upload"
        );
        assert_eq!(
            state.cache_invalidations(),
            before_invalidations,
            "clean repeated Update invalidated warm caches"
        );
        assert!(state.caches_warm());
        assert_eq!(state.compose_expected_frame().unwrap(), first);
        assert_eq!(state.compose_warm_frame().unwrap(), first);
    }
}

#[test]
fn fast_step_keyboard_edges_reach_session_on_same_tick_with_zero_lag() {
    let pack = crate::controls::default_sandbox_pack();
    let scratch = unique_scratch("zero-lag");
    let paths = IsolatedPaths::create(&pack, &scratch).unwrap();
    let cfg = BootConfig {
        pack_dir: pack,
        scratch_dir: scratch.clone(),
        start_at_title: true,
        enable_battles: true,
        mount_battle_stage: false,
        attach_save_store: true,
        seed_slot_0: None,
        display_path: DisplayPath::StrictCompose,
    };
    let mut resource = PsivSessionResource::load(&cfg, &paths).unwrap();
    resource.defer_upload = true;
    assert!(resource.session().title().is_some());

    // Minimal non-GPU Bevy world exercising the exact real PreUpdate ->
    // FixedUpdate (60 Hz) -> Update schedule without a diverged fast-step schedule.
    let mut app = build_non_gpu_app(resource);

    let mut feeder = KeyboardEdgeFeeder::new();
    // The first input must reach the title state on the first tick.
    feeder
        .step(&mut app, &[keymap::primary_key(Button::Speak)])
        .unwrap();
    let mut state = app.world_mut().resource_mut::<PsivSessionResource>();
    assert_eq!(state.clock().steps, 1);
    assert_eq!(state.clock().animation_tick, 1);
    assert_eq!(state.presenter().tick(), 1);
    assert_eq!(state.last_frame_mode(), Some(FrameMode::Title));
    assert_eq!(
        state.session().title().unwrap().phase,
        psiv_runtime::TitlePhase::Reveal
    );
    assert_eq!(
        state.render_uploads(),
        0,
        "deferred-upload step must not upload frames"
    );
    assert_eq!(state.cache_invalidations(), 0);

    // Rendering the Title frame (both cold and warm) never advances clocks.
    let before = state.clock();
    let cold_frame = state.compose_expected_frame().unwrap();
    let warm_frame = state.compose_warm_frame().unwrap();
    cold_frame.covered(FULL_RECT).unwrap();
    assert_eq!(cold_frame, warm_frame);
    assert_eq!(state.clock(), before);
    assert_eq!(state.cache_invalidations(), 0);

    std::fs::remove_dir_all(&scratch).unwrap();
}

#[test]
fn repeated_draws_are_clock_free_and_bit_identical_across_modes() {
    let pack = crate::controls::default_sandbox_pack();
    let scratch_title = unique_scratch("repeat-title-camp");
    let paths_title = IsolatedPaths::create(&pack, &scratch_title).unwrap();
    let cfg_title = BootConfig {
        pack_dir: pack.clone(),
        scratch_dir: scratch_title.clone(),
        start_at_title: true,
        enable_battles: true,
        mount_battle_stage: false,
        attach_save_store: true,
        seed_slot_0: None,
        display_path: DisplayPath::StrictCompose,
    };
    let mut app = build_non_gpu_app(PsivSessionResource::load(&cfg_title, &paths_title).unwrap());
    let mut feeder = KeyboardEdgeFeeder::new();

    // 1. Title boot (tick 0): first zero-step Update uploads once; repeated draws stay immutable.
    app.update();
    assert_eq!(
        app.world()
            .resource::<PsivSessionResource>()
            .render_uploads(),
        1
    );
    assert_repeated_draws_stable(&mut app);

    // 2. Advance Title -> START -> settled SandboxTown field.
    let speak = [keymap::primary_key(Button::Speak)];
    for keys in [
        &speak[..],
        &[],
        &speak[..],
        &[],
        &speak[..],
        &[],
        &speak[..],
        &[],
    ] {
        feeder.step(&mut app, keys).unwrap();
    }
    for _ in 0..24 {
        feeder.step(&mut app, &[]).unwrap();
    }
    assert!(
        app.world()
            .resource::<PsivSessionResource>()
            .session()
            .title()
            .is_none()
    );
    assert!(
        app.world()
            .resource::<PsivSessionResource>()
            .presenter()
            .display()
            .transition()
            .is_none()
    );
    assert_repeated_draws_stable(&mut app);

    // 3. Camp SystemRoot over field.
    feeder
        .step(&mut app, &[keymap::primary_key(Button::Start)])
        .unwrap();
    assert_eq!(
        app.world()
            .resource::<PsivSessionResource>()
            .session()
            .camp_view()
            .map(|v| v.page),
        Some(psiv_runtime::CampPage::SystemRoot)
    );
    assert_repeated_draws_stable(&mut app);
    std::fs::remove_dir_all(&scratch_title).unwrap();

    // 4. Field dialogue with Guide NPC #1.
    let scratch_dlg = unique_scratch("repeat-dialogue");
    let paths_dlg = IsolatedPaths::create(&pack, &scratch_dlg).unwrap();
    let cfg_dlg = BootConfig {
        pack_dir: pack,
        scratch_dir: scratch_dlg.clone(),
        start_at_title: false,
        enable_battles: true,
        mount_battle_stage: false,
        attach_save_store: true,
        seed_slot_0: None,
        display_path: DisplayPath::StrictCompose,
    };
    let mut dlg_app = build_non_gpu_app(PsivSessionResource::load(&cfg_dlg, &paths_dlg).unwrap());
    let mut dlg_feeder = KeyboardEdgeFeeder::new();
    let right = [keymap::primary_key(Button::Right)];
    let up = [keymap::primary_key(Button::Up)];
    let neutral: [KeyCode; 0] = [];
    for (keys, count) in [
        (&neutral[..], 22),
        (&right[..], 16),
        (&neutral[..], 2),
        (&up[..], 1),
        (&neutral[..], 1),
        (&speak[..], 1),
        (&neutral[..], 12),
    ] {
        for _ in 0..count {
            dlg_feeder.step(&mut dlg_app, keys).unwrap();
        }
    }
    assert!(
        dlg_app
            .world()
            .resource::<PsivSessionResource>()
            .session()
            .runtime()
            .dialogue_open()
    );
    assert_repeated_draws_stable(&mut dlg_app);
    std::fs::remove_dir_all(&scratch_dlg).unwrap();
}

#[test]
fn skipped_draws_match_dense_draws_in_clock_state_and_pixels() {
    let pack = crate::controls::default_sandbox_pack();
    let scratch_dense = unique_scratch("skip-vs-dense-a");
    let scratch_skip = unique_scratch("skip-vs-dense-b");
    let paths_dense = IsolatedPaths::create(&pack, &scratch_dense).unwrap();
    let paths_skip = IsolatedPaths::create(&pack, &scratch_skip).unwrap();

    let dense_res = PsivSessionResource::load(
        &BootConfig {
            pack_dir: pack.clone(),
            scratch_dir: scratch_dense.clone(),
            start_at_title: false,
            enable_battles: true,
            mount_battle_stage: false,
            attach_save_store: true,
            seed_slot_0: None,
            display_path: DisplayPath::StrictCompose,
        },
        &paths_dense,
    )
    .unwrap();
    let mut skip_res = PsivSessionResource::load(
        &BootConfig {
            pack_dir: pack,
            scratch_dir: scratch_skip.clone(),
            start_at_title: false,
            enable_battles: true,
            mount_battle_stage: false,
            attach_save_store: true,
            seed_slot_0: None,
            display_path: DisplayPath::StrictCompose,
        },
        &paths_skip,
    )
    .unwrap();
    skip_res.defer_upload = true;

    let mut dense_app = build_non_gpu_app(dense_res);
    let mut skip_app = build_non_gpu_app(skip_res);
    let mut dense_feeder = KeyboardEdgeFeeder::new();
    let mut skip_feeder = KeyboardEdgeFeeder::new();

    let right = [keymap::primary_key(Button::Right)];
    let up = [keymap::primary_key(Button::Up)];
    let speak = [keymap::primary_key(Button::Speak)];
    let neutral: [KeyCode; 0] = [];
    for (keys, count) in [
        (&neutral[..], 22),
        (&right[..], 16),
        (&neutral[..], 2),
        (&up[..], 1),
        (&neutral[..], 1),
        (&speak[..], 1),
        (&neutral[..], 12),
    ] {
        for _ in 0..count {
            dense_feeder.step(&mut dense_app, keys).unwrap();
            skip_feeder.step(&mut skip_app, keys).unwrap();
        }
    }

    {
        let dense = dense_app.world().resource::<PsivSessionResource>();
        let skipped = skip_app.world().resource::<PsivSessionResource>();
        assert!(dense.render_uploads() > 0);
        assert_eq!(skipped.render_uploads(), 0);
        assert_eq!(dense.cache_invalidations(), 0);
        assert_eq!(skipped.cache_invalidations(), 0);
        assert_eq!(dense.clock(), skipped.clock());
        assert_eq!(dense.presenter().tick(), skipped.presenter().tick());
        assert_eq!(dense.last_frame_mode(), skipped.last_frame_mode());
        assert_eq!(
            dense.session().runtime().state().cell(),
            skipped.session().runtime().state().cell()
        );
        assert_eq!(
            dense.session().runtime().state().facing(),
            skipped.session().runtime().state().facing()
        );
        assert!(dense.session().runtime().dialogue_open());
        assert!(skipped.session().runtime().dialogue_open());
        assert_eq!(
            dense.session().runtime().dialogue_view().map(|v| v.lines),
            skipped.session().runtime().dialogue_view().map(|v| v.lines)
        );
        assert_eq!(
            dense.session().runtime().slot_bytes(0).unwrap(),
            skipped.session().runtime().slot_bytes(0).unwrap()
        );
    }

    let (dense_cold, dense_warm) = {
        let mut dense = dense_app.world_mut().resource_mut::<PsivSessionResource>();
        (
            dense.compose_expected_frame().unwrap(),
            dense.compose_warm_frame().unwrap(),
        )
    };
    let (skipped_cold, skipped_warm) = {
        let mut skipped = skip_app.world_mut().resource_mut::<PsivSessionResource>();
        (
            skipped.compose_expected_frame().unwrap(),
            skipped.compose_warm_frame().unwrap(),
        )
    };
    dense_cold.covered(FULL_RECT).unwrap();
    assert_eq!(dense_cold, dense_warm);
    assert_eq!(dense_cold, skipped_cold);
    assert_eq!(dense_cold, skipped_warm);

    std::fs::remove_dir_all(&scratch_dense).unwrap();
    std::fs::remove_dir_all(&scratch_skip).unwrap();
}

#[test]
fn pre_tick_input_waits_for_fixed_tick_and_lands_on_tick_one_without_lag() {
    let pack = crate::controls::default_sandbox_pack();

    // 1. Title: key pressed during zero-step pre-tick presentation stays latched without
    // advancing clocks, then lands on tick 1 (Sega -> Reveal) with zero lag.
    let scratch_title = unique_scratch("pre-tick-title");
    let paths_title = IsolatedPaths::create(&pack, &scratch_title).unwrap();
    let mut title_app = build_non_gpu_app(
        PsivSessionResource::load(
            &BootConfig {
                pack_dir: pack.clone(),
                scratch_dir: scratch_title.clone(),
                start_at_title: true,
                enable_battles: true,
                mount_battle_stage: false,
                attach_save_store: true,
                seed_slot_0: None,
                display_path: DisplayPath::StrictCompose,
            },
            &paths_title,
        )
        .unwrap(),
    );
    title_app.update();
    assert_eq!(
        title_app
            .world()
            .resource::<PsivSessionResource>()
            .clock()
            .steps,
        0
    );
    assert_eq!(
        title_app
            .world()
            .resource::<PsivSessionResource>()
            .render_uploads(),
        1
    );

    let speak_key = keymap::primary_key(Button::Speak);
    title_app
        .world_mut()
        .write_message(KeyboardInput {
            key_code: speak_key,
            logical_key: Key::Unidentified(NativeKey::Unidentified),
            state: ButtonState::Pressed,
            text: None,
            repeat: false,
            window: Entity::PLACEHOLDER,
        })
        .expect("Messages<KeyboardInput>");
    // Zero-step Update latches PreUpdate input without running FixedUpdate or ticking.
    title_app.update();
    {
        assert!(
            title_app
                .world()
                .resource::<ButtonInput<KeyCode>>()
                .pressed(speak_key)
        );
        let state = title_app.world().resource::<PsivSessionResource>();
        assert_eq!(state.clock().steps, 0);
        assert_eq!(state.clock().animation_tick, 0);
        assert_eq!(
            state.session().title().unwrap().phase,
            psiv_runtime::TitlePhase::Sega
        );
        assert_eq!(state.render_uploads(), 1);
    }

    // First fixed tick consumes the pre-tick held key immediately.
    title_app.insert_resource(TimeUpdateStrategy::FixedTimesteps(1));
    title_app.update();
    title_app.insert_resource(TimeUpdateStrategy::FixedTimesteps(0));
    {
        let state = title_app.world().resource::<PsivSessionResource>();
        assert_eq!(state.clock().steps, 1);
        assert_eq!(state.clock().animation_tick, 1);
        assert_eq!(state.presenter().tick(), 1);
        assert_eq!(state.last_frame_mode(), Some(FrameMode::Title));
        assert_eq!(
            state.session().title().unwrap().phase,
            psiv_runtime::TitlePhase::Reveal
        );
        assert_eq!(state.render_uploads(), 2);
        let expected = state.compose_expected_frame().unwrap();
        expected.covered(FULL_RECT).unwrap();
        assert_eq!(state.last_rendered_frame(), Some(&expected));
    }
    std::fs::remove_dir_all(&scratch_title).unwrap();

    // 2. Field: directional input pressed before tick 1 waits for FixedUpdate and starts
    // stepping on tick 1 without advancing clocks during pre-tick presentation.
    let scratch_field = unique_scratch("pre-tick-field");
    let paths_field = IsolatedPaths::create(&pack, &scratch_field).unwrap();
    let mut field_app = build_non_gpu_app(
        PsivSessionResource::load(
            &BootConfig {
                pack_dir: pack,
                scratch_dir: scratch_field.clone(),
                start_at_title: false,
                enable_battles: true,
                mount_battle_stage: false,
                attach_save_store: true,
                seed_slot_0: None,
                display_path: DisplayPath::StrictCompose,
            },
            &paths_field,
        )
        .unwrap(),
    );
    field_app.update();
    let right_key = keymap::primary_key(Button::Right);
    field_app
        .world_mut()
        .write_message(KeyboardInput {
            key_code: right_key,
            logical_key: Key::Unidentified(NativeKey::Unidentified),
            state: ButtonState::Pressed,
            text: None,
            repeat: false,
            window: Entity::PLACEHOLDER,
        })
        .expect("Messages<KeyboardInput>");
    field_app.update();
    {
        assert!(
            field_app
                .world()
                .resource::<ButtonInput<KeyCode>>()
                .pressed(right_key)
        );
        let state = field_app.world().resource::<PsivSessionResource>();
        assert_eq!(state.clock().steps, 0);
        assert_eq!(state.clock().animation_tick, 0);
        assert!(!state.session().runtime().state().is_stepping());
    }

    field_app.insert_resource(TimeUpdateStrategy::FixedTimesteps(1));
    field_app.update();
    field_app.insert_resource(TimeUpdateStrategy::FixedTimesteps(0));
    {
        let state = field_app.world().resource::<PsivSessionResource>();
        assert_eq!(state.clock().steps, 1);
        assert_eq!(state.clock().animation_tick, 1);
        assert_eq!(state.last_frame_mode(), Some(FrameMode::Field));
        assert_eq!(
            state.last_effects().and_then(|e| e.field_input),
            Some(Input::Direction(Direction::Right))
        );
        assert!(state.session().runtime().state().is_stepping());
        assert_eq!(state.session().runtime().state().facing(), Direction::Right);
        let expected = state.compose_expected_frame().unwrap();
        expected.covered(FULL_RECT).unwrap();
        assert_eq!(state.last_rendered_frame(), Some(&expected));
    }
    std::fs::remove_dir_all(&scratch_field).unwrap();
}

#[test]
fn presenter_refuses_mid_tick_stale_session_and_unmounted_battle_draws() {
    let pack = crate::controls::default_sandbox_pack();
    let scratch = unique_scratch("presenter-refusals");
    let paths = IsolatedPaths::create(&pack, &scratch).unwrap();
    let cfg = BootConfig {
        pack_dir: pack,
        scratch_dir: scratch.clone(),
        start_at_title: false,
        enable_battles: true,
        mount_battle_stage: false,
        attach_save_store: false,
        seed_slot_0: None,
        display_path: DisplayPath::StrictCompose,
    };
    let mut state = PsivSessionResource::load(&cfg, &paths).unwrap();
    let initial_expected = state.compose_expected_frame().unwrap();
    initial_expected.covered(FULL_RECT).unwrap();

    let mut images = Assets::<Image>::default();
    let w = NonZeroU32::new(WIDTH as u32).unwrap();
    let h = NonZeroU32::new(HEIGHT as u32).unwrap();
    let handle = create_rgb_upload_image(&mut images, w, h).unwrap();
    let frame_tex = FrameTexture {
        image: handle.clone(),
        width: w,
        height: h,
    };
    sync_frame_into_assets(&mut state, &frame_tex, &mut images).unwrap();
    assert!(state.caches_warm());
    assert_eq!(state.cache_invalidations(), 0);

    // 1. Mid-tick (begin_tick without observe_frame) refuses draw, invalidates
    // warm caches, and clears stale texture.
    clear_rgba8_image(&mut images, &handle, w, h, [99, 88, 77, 255]).unwrap();
    let token = state.presenter.begin_tick(Some(state.session.activity()));
    assert!(
        state.needs_sync(),
        "mid-tick must mark host out of sync even when frame_dirty was false"
    );
    let mid_err = sync_frame_into_assets(&mut state, &frame_tex, &mut images)
        .expect_err("mid-tick draw before observe_frame must fail");
    assert!(!state.caches_warm());
    assert_eq!(state.cache_invalidations(), 1);
    assert_eq!(state.render_residency(), RenderResidency::default());
    assert!(state.last_rendered_frame().is_none());
    assert_eq!(state.last_render_error(), Some(mid_err.as_str()));
    assert_eq!(
        images.get(&handle).unwrap().data.as_deref(),
        Some([0u8, 0, 0, 255].repeat(WIDTH * HEIGHT).as_slice())
    );

    let frame = state.session.frame(Pad::NEUTRAL);
    let _ = state
        .presenter
        .observe_frame(token, &state.session, frame, &state.pack);
    sync_frame_into_assets(&mut state, &frame_tex, &mut images).unwrap();
    assert!(state.caches_warm());
    let recovered_expected = state.compose_expected_frame().unwrap();
    assert_eq!(state.last_rendered_frame(), Some(&recovered_expected));

    // 2. Unobserved Session advance invalidates PresentationState snapshot.
    let _ = state.session.frame(Pad::NEUTRAL);
    assert!(state.needs_sync());
    assert!(
        state.compose_expected_frame().is_err(),
        "stale PresentationState must refuse cold compose on unobserved Session advance"
    );
    assert!(
        state.compose_warm_frame().is_err(),
        "stale PresentationState must refuse warm compose on unobserved Session advance"
    );
    assert!(!state.caches_warm());
    assert_eq!(state.cache_invalidations(), 2);

    let stale_clock = state.clock();
    state.step_with_pad(Pad::NEUTRAL);
    assert_eq!(
        state.clock(),
        stale_clock,
        "a rejected frame must not advance host time"
    );
    assert!(state.latched_step_error().is_some());

    // A missed frame permanently invalidates the first host's history.
    let mut state = PsivSessionResource::load(&cfg, &paths).unwrap();
    sync_frame_into_assets(&mut state, &frame_tex, &mut images).unwrap();
    assert!(state.caches_warm());

    // 3. Active battle without a mounted Stage refuses with exact Unsupported::Mode("battle").
    let _ = state.session.debug_battle(0x0000);
    state.step_with_pad(Pad::NEUTRAL);
    assert!(state.session().battle_active());
    assert_eq!(state.last_frame_mode(), Some(FrameMode::Battle));
    let expected_battle_err = Unsupported::Mode("battle").to_string();
    assert_eq!(
        state.compose_expected_frame(),
        Err(expected_battle_err.clone())
    );
    let invalidations_before_battle = state.cache_invalidations();
    clear_rgba8_image(&mut images, &handle, w, h, [55, 66, 77, 255]).unwrap();
    let err = sync_frame_into_assets(&mut state, &frame_tex, &mut images)
        .expect_err("unmounted battle upload must fail closed");
    assert_eq!(err, expected_battle_err);
    assert!(!state.caches_warm());
    assert_eq!(state.cache_invalidations(), invalidations_before_battle + 1);
    assert_eq!(state.render_residency(), RenderResidency::default());
    assert_eq!(
        state.last_render_error(),
        Some(expected_battle_err.as_str())
    );
    assert_eq!(
        images.get(&handle).unwrap().data.as_deref(),
        Some([0u8, 0, 0, 255].repeat(WIDTH * HEIGHT).as_slice())
    );

    std::fs::remove_dir_all(&scratch).unwrap();
}

#[test]
fn camp_save_latches_clear_on_subsequent_frame_and_mutually_exclude() {
    let pack = crate::controls::default_sandbox_pack();

    // Store-backed session: success edge lands on the exact confirm press frame and clears next frame.
    let scratch_ok = unique_scratch("save-latch-ok");
    let paths_ok = IsolatedPaths::create(&pack, &scratch_ok).unwrap();
    let cfg_ok = BootConfig {
        pack_dir: pack.clone(),
        scratch_dir: scratch_ok.clone(),
        start_at_title: false,
        enable_battles: true,
        mount_battle_stage: false,
        attach_save_store: true,
        seed_slot_0: None,
        display_path: DisplayPath::StrictCompose,
    };
    let mut res_ok = PsivSessionResource::load(&cfg_ok, &paths_ok).unwrap();
    res_ok.step_with_pad(Pad::new(Button::Start));
    res_ok.step_with_pad(Pad::NEUTRAL);
    res_ok.step_with_pad(Pad::new(Button::Speak));
    res_ok.step_with_pad(Pad::NEUTRAL);
    assert_eq!(
        res_ok.session().camp_view().map(|v| v.page),
        Some(psiv_runtime::CampPage::SaveSlots)
    );
    res_ok.step_with_pad(Pad::new(Button::Speak));
    assert_eq!(res_ok.last_camp_save_written(), Some(0));
    assert_eq!(res_ok.last_camp_save_error(), None);
    res_ok.step_with_pad(Pad::NEUTRAL);
    assert_eq!(res_ok.last_camp_save_written(), None);
    assert_eq!(res_ok.last_camp_save_error(), None);
    std::fs::remove_dir_all(&scratch_ok).unwrap();

    // Storeless session: error edge lands on the exact confirm press frame and clears next frame.
    let scratch_err = unique_scratch("save-latch-err");
    let paths_err = IsolatedPaths::create(&pack, &scratch_err).unwrap();
    let cfg_err = BootConfig {
        pack_dir: pack,
        scratch_dir: scratch_err.clone(),
        start_at_title: false,
        enable_battles: true,
        mount_battle_stage: false,
        attach_save_store: false,
        seed_slot_0: None,
        display_path: DisplayPath::StrictCompose,
    };
    let mut res_err = PsivSessionResource::load(&cfg_err, &paths_err).unwrap();
    res_err.step_with_pad(Pad::new(Button::Start));
    res_err.step_with_pad(Pad::NEUTRAL);
    res_err.step_with_pad(Pad::new(Button::Speak));
    res_err.step_with_pad(Pad::NEUTRAL);
    res_err.step_with_pad(Pad::new(Button::Speak));
    assert_eq!(res_err.last_camp_save_written(), None);
    let expected_err = psiv_runtime::SessionSaveError::NoDirectory.to_string();
    assert_eq!(res_err.last_camp_save_error(), Some(expected_err.as_str()));
    res_err.step_with_pad(Pad::NEUTRAL);
    assert_eq!(res_err.last_camp_save_written(), None);
    assert_eq!(res_err.last_camp_save_error(), None);
    std::fs::remove_dir_all(&scratch_err).unwrap();
}

#[test]
fn sync_frame_into_assets_clears_stale_pixels_and_records_error_on_upload_failure() {
    let pack = crate::controls::default_sandbox_pack();
    let scratch = unique_scratch("sync-upload-err");
    let paths = IsolatedPaths::create(&pack, &scratch).unwrap();
    let cfg = BootConfig {
        pack_dir: pack,
        scratch_dir: scratch.clone(),
        start_at_title: true,
        enable_battles: false,
        mount_battle_stage: false,
        attach_save_store: false,
        seed_slot_0: None,
        display_path: DisplayPath::StrictCompose,
    };
    let mut state = PsivSessionResource::load(&cfg, &paths).unwrap();
    let mut images = Assets::<Image>::default();
    let w = NonZeroU32::new(2).unwrap();
    let h = NonZeroU32::new(2).unwrap();
    let handle = create_rgb_upload_image(&mut images, w, h).unwrap();
    // Seed non-black pixels to prove upload failure clears stale frame data.
    clear_rgba8_image(&mut images, &handle, w, h, [99, 88, 77, 255]).unwrap();
    let frame_tex = FrameTexture {
        image: handle.clone(),
        width: w,
        height: h,
    };

    let err = sync_frame_into_assets(&mut state, &frame_tex, &mut images)
        .expect_err("320x224 frame upload into 2x2 texture must fail");
    assert!(!state.caches_warm());
    assert_eq!(state.cache_invalidations(), 1);
    assert_eq!(state.render_residency(), RenderResidency::default());
    assert!(state.last_rendered_frame().is_none());
    assert_eq!(state.last_render_error(), Some(err.as_str()));
    assert_eq!(state.render_uploads(), 0);
    assert_eq!(
        images.get(&handle).unwrap().data.as_deref(),
        Some([0u8, 0, 0, 255].repeat(4).as_slice())
    );

    std::fs::remove_dir_all(&scratch).unwrap();
}

#[test]
fn cache_persistence_invalidation_and_zero_tick_rerender_match_cold_expected() {
    let pack = crate::controls::default_sandbox_pack();
    let scratch = unique_scratch("cache-lifecycle");
    let paths = IsolatedPaths::create(&pack, &scratch).unwrap();
    let cfg = BootConfig {
        pack_dir: pack,
        scratch_dir: scratch.clone(),
        start_at_title: false,
        enable_battles: false,
        mount_battle_stage: false,
        attach_save_store: true,
        seed_slot_0: None,
        display_path: DisplayPath::StrictCompose,
    };
    let mut app = build_non_gpu_app(PsivSessionResource::load(&cfg, &paths).unwrap());
    let mut feeder = KeyboardEdgeFeeder::new();

    // 1. Real frames warm and persist caches with zero invalidations.
    for _ in 0..24 {
        feeder.step(&mut app, &[]).unwrap();
    }
    let (clock_settled, uploads_settled, expected_settled) = {
        let state = app.world().resource::<PsivSessionResource>();
        assert!(state.caches_warm());
        assert_eq!(state.cache_invalidations(), 0);
        assert!(state.presenter().display().transition().is_none());
        let expected = state.compose_expected_frame().unwrap();
        expected.covered(FULL_RECT).unwrap();
        assert_eq!(state.last_rendered_frame(), Some(&expected));
        (state.clock(), state.render_uploads(), expected)
    };

    // 2. Clean repeated zero-step Update does no redundant upload or invalidation.
    app.update();
    {
        let state = app.world().resource::<PsivSessionResource>();
        assert_eq!(state.clock(), clock_settled);
        assert_eq!(state.render_uploads(), uploads_settled);
        assert_eq!(state.cache_invalidations(), 0);
        assert!(state.caches_warm());
    }

    // 3. Forced zero-tick warm rerender re-composes and re-uploads without invalidating caches.
    app.world_mut()
        .resource_mut::<PsivSessionResource>()
        .mark_frame_dirty();
    app.update();
    {
        let state = app.world().resource::<PsivSessionResource>();
        assert_eq!(state.clock(), clock_settled);
        assert_eq!(state.render_uploads(), uploads_settled + 1);
        assert_eq!(state.cache_invalidations(), 0);
        assert!(state.caches_warm());
        assert_eq!(state.last_rendered_frame(), Some(&expected_settled));
    }

    // 4. Explicit cache invalidation drops caches, then zero-tick Update rebuilds bit-identical frame.
    {
        let mut state = app.world_mut().resource_mut::<PsivSessionResource>();
        state.invalidate_caches();
        assert!(!state.caches_warm());
        assert_eq!(state.cache_invalidations(), 1);
        assert_eq!(state.render_residency(), RenderResidency::default());
        assert!(state.last_rendered_frame().is_none());
    }
    app.update();
    {
        let state = app.world().resource::<PsivSessionResource>();
        assert_eq!(state.clock(), clock_settled);
        assert_eq!(state.render_uploads(), uploads_settled + 2);
        assert_eq!(state.cache_invalidations(), 1);
        assert!(state.caches_warm());
        assert_eq!(state.last_rendered_frame(), Some(&expected_settled));
    }

    // 5. Unobserved session advance while frame_dirty == false still triggers sync failure & clears texture.
    {
        let mut state = app.world_mut().resource_mut::<PsivSessionResource>();
        assert!(!state.frame_dirty);
        let _ = state.session.frame(Pad::NEUTRAL);
        assert!(state.needs_sync());
    }
    app.update();
    {
        let state = app.world().resource::<PsivSessionResource>();
        assert!(!state.caches_warm());
        assert_eq!(state.cache_invalidations(), 2);
        assert!(state.last_rendered_frame().is_none());
        assert!(state.last_render_error().is_some());
        let handle = &app.world().resource::<FrameTexture>().image;
        let images = app.world().resource::<Assets<Image>>();
        assert_eq!(
            images.get(handle).unwrap().data.as_deref(),
            Some([0u8, 0, 0, 255].repeat(WIDTH * HEIGHT).as_slice())
        );
    }

    std::fs::remove_dir_all(&scratch).unwrap();
}

#[test]
fn unobserved_title_advance_is_refused_and_clears_stale_pixels() {
    let pack = crate::controls::default_sandbox_pack();
    let scratch = unique_scratch("stale-title");
    let paths = IsolatedPaths::create(&pack, &scratch).unwrap();
    let cfg = BootConfig {
        pack_dir: pack,
        scratch_dir: scratch.clone(),
        start_at_title: true,
        enable_battles: false,
        mount_battle_stage: false,
        attach_save_store: false,
        seed_slot_0: None,
        display_path: DisplayPath::StrictCompose,
    };
    let mut app = build_non_gpu_app(PsivSessionResource::load(&cfg, &paths).unwrap());
    app.update();
    {
        let state = app.world().resource::<PsivSessionResource>();
        assert!(state.caches_warm());
        assert_eq!(state.cache_invalidations(), 0);
        assert_eq!(state.clock().main_frame_count, 0);
        assert!(state.last_rendered_frame().is_some());
    }

    // Advance Title unobserved while main_frame_count stays 0 and frame_dirty is false.
    {
        let mut state = app.world_mut().resource_mut::<PsivSessionResource>();
        let _ = state.session.frame(Pad::new(Button::Speak));
        assert_eq!(state.clock().main_frame_count, 0);
        assert!(!state.frame_dirty);
        assert!(state.needs_sync());
        assert!(state.compose_expected_frame().is_err());
    }
    app.update();
    {
        let state = app.world().resource::<PsivSessionResource>();
        assert!(!state.caches_warm());
        assert_eq!(state.cache_invalidations(), 1);
        assert!(state.last_rendered_frame().is_none());
        let expected_err =
            Unsupported::Stage("presentation state is not observed for this session frame".into())
                .to_string();
        assert_eq!(state.last_render_error(), Some(expected_err.as_str()));
        let handle = &app.world().resource::<FrameTexture>().image;
        let images = app.world().resource::<Assets<Image>>();
        assert_eq!(
            images.get(handle).unwrap().data.as_deref(),
            Some([0u8, 0, 0, 255].repeat(WIDTH * HEIGHT).as_slice())
        );
    }

    std::fs::remove_dir_all(&scratch).unwrap();
}

mod diagnostics;
