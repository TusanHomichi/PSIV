use super::*;
use crate::viewport::{
    BASE_HEIGHT, BASE_WIDTH, SmoothCamera, WIDESCREEN_MAX_WORLD_W, clamp_widescreen_camera_x,
};

fn center_for(pos: (i32, i32), aperture_w: f32, clamp_map_w: Option<f32>) -> (f32, f32) {
    let mut cx = pos.0 as f32 + BASE_WIDTH * 0.5;
    let cy = pos.1 as f32 + BASE_HEIGHT * 0.5;
    if aperture_w > BASE_WIDTH
        && let Some(mw) = clamp_map_w
    {
        cx = clamp_widescreen_camera_x(cx, aperture_w, mw);
    }
    (cx, cy)
}

fn plan_for_smooth_step(
    cam: &SmoothCamera,
    map_id: u16,
    runtime_camera: (i32, i32),
    presentation_center: (f32, f32),
    aperture: (f32, f32),
    clamp_map_w: Option<f32>,
    wrapping_bounds: Option<(usize, usize)>,
) -> Option<FieldViewport> {
    let (prev_pos, curr_pos) = cam.planned_endpoints(map_id, runtime_camera);
    let ep0 = center_for(prev_pos, aperture.0, clamp_map_w);
    let ep1 = center_for(curr_pos, aperture.0, clamp_map_w);
    plan_field_viewport(CanvasViewportRequest {
        verification_neutral: false,
        runtime_camera,
        presentation_center,
        aperture,
        smooth_guard: SmoothViewportGuard::Enabled {
            endpoints: (ep0, ep1),
        },
        wrapping_bounds,
    })
}

#[test]
fn verification_neutral_always_selects_native_320x224_at_runtime_camera() {
    let vp = plan_field_viewport(CanvasViewportRequest {
        verification_neutral: true,
        runtime_camera: (48, 96),
        presentation_center: (250.5, 208.25),
        aperture: (WIDESCREEN_MAX_WORLD_W, BASE_HEIGHT),
        smooth_guard: SmoothViewportGuard::Enabled {
            endpoints: ((240.0, 200.0), (256.0, 216.0)),
        },
        wrapping_bounds: None,
    })
    .expect("native viewport");
    assert_eq!(vp, FieldViewport::native((48, 96)));
}

#[test]
fn ordinary_native_and_smooth_guard_viewports_cover_their_apertures() {
    let native = plan_field_viewport(CanvasViewportRequest {
        verification_neutral: false,
        runtime_camera: (100, 200),
        presentation_center: (260.0, 312.0),
        aperture: (BASE_WIDTH, BASE_HEIGHT),
        smooth_guard: SmoothViewportGuard::Disabled,
        wrapping_bounds: None,
    })
    .expect("native viewport");
    assert_eq!(native, FieldViewport::native((100, 200)));
    assert!(viewport_covers(
        native,
        (260.0, 312.0),
        (BASE_WIDTH, BASE_HEIGHT)
    ));
    assert!(!viewport_covers(
        native,
        (260.25, 312.0),
        (BASE_WIDTH, BASE_HEIGHT)
    ));

    let guarded = plan_field_viewport(CanvasViewportRequest {
        verification_neutral: false,
        runtime_camera: (100, 200),
        presentation_center: (260.0, 312.0),
        aperture: (BASE_WIDTH, BASE_HEIGHT),
        smooth_guard: SmoothViewportGuard::Enabled {
            endpoints: ((260.0, 312.0), (260.0, 312.0)),
        },
        wrapping_bounds: None,
    })
    .expect("guarded native viewport");
    assert_eq!(guarded.origin(), (92, 192));
    assert_eq!((guarded.width(), guarded.height()), (337, 241));
    assert!(viewport_covers(
        guarded,
        (268.0, 320.0),
        (BASE_WIDTH, BASE_HEIGHT)
    ));
    assert!(viewport_covers(
        guarded,
        (252.0, 304.0),
        (BASE_WIDTH, BASE_HEIGHT)
    ));
    // Gliding past the reserved guard still triggers a wall-clock refresh.
    assert!(!viewport_covers(
        guarded,
        (269.25, 312.0),
        (BASE_WIDTH, BASE_HEIGHT)
    ));
}

#[test]
fn smooth_camera_ordinary_glides_reversing_and_stopping_keep_stable_size_and_zero_misses() {
    for (aperture, clamp_map_w, expected_size) in [
        ((BASE_WIDTH, BASE_HEIGHT), None, (337, 241)),
        (
            (WIDESCREEN_MAX_WORLD_W, BASE_HEIGHT),
            Some(1024.0),
            (416, 241),
        ),
    ] {
        let mut cam = SmoothCamera::default();
        cam.snap(0x010, (100, 200));

        // Stationary, +2px walk, +2px walk, -2px reverse, +4px vehicle,
        // -4px reverse, diagonal 4px, and stop.
        let path = [
            (100, 200),
            (102, 200),
            (104, 200),
            (102, 200),
            (106, 200),
            (102, 200),
            (106, 204),
            (102, 200),
            (102, 200),
        ];
        for next in path {
            let curr_center = center_for(next, aperture.0, clamp_map_w);
            let vp_before =
                plan_for_smooth_step(&cam, 0x010, next, curr_center, aperture, clamp_map_w, None)
                    .expect("before record_tick");
            assert_eq!((vp_before.width(), vp_before.height()), expected_size);

            cam.record_tick(0x010, next);
            let vp_after =
                plan_for_smooth_step(&cam, 0x010, next, curr_center, aperture, clamp_map_w, None)
                    .expect("after record_tick");
            assert_eq!(
                vp_before, vp_after,
                "sync_visuals (before record_tick) and sync_viewport (after) must match for {next:?}"
            );

            // Every wall-clock interpolation fraction in [0.0, 1.0] fits without refresh.
            for step in 0..=16 {
                let fraction = step as f32 / 16.0;
                let raw = cam.interpolated_center(true, fraction).expect("center");
                let clamped_x = if aperture.0 > BASE_WIDTH
                    && let Some(mw) = clamp_map_w
                {
                    clamp_widescreen_camera_x(raw.0, aperture.0, mw)
                } else {
                    raw.0
                };
                assert!(
                    viewport_covers(vp_before, (clamped_x, raw.1), aperture),
                    "vp {vp_before:?} must cover fraction {fraction} center ({clamped_x}, {})",
                    raw.1
                );
            }
        }
    }
}

#[test]
fn smooth_camera_16px_interpolation_covers_both_clamped_endpoints_in_native_and_16x9() {
    for (aperture, clamp_map_w, expected_size, start, next) in [
        // Native 320x224: +16px and -16px diagonal.
        (
            (BASE_WIDTH, BASE_HEIGHT),
            None,
            (337, 241),
            (100, 200),
            (116, 216),
        ),
        (
            (BASE_WIDTH, BASE_HEIGHT),
            None,
            (337, 241),
            (116, 216),
            (100, 200),
        ),
        // 16:9 widescreen interior +16px and -16px.
        (
            (WIDESCREEN_MAX_WORLD_W, BASE_HEIGHT),
            Some(1024.0),
            (416, 241),
            (100, 200),
            (116, 216),
        ),
        (
            (WIDESCREEN_MAX_WORLD_W, BASE_HEIGHT),
            Some(1024.0),
            (416, 241),
            (116, 216),
            (100, 200),
        ),
        // 16:9 widescreen crossing left clamp edge (clamped fractional endpoint -> unclamped).
        (
            (WIDESCREEN_MAX_WORLD_W, BASE_HEIGHT),
            Some(1024.0),
            (416, 241),
            (32, 100),
            (48, 116),
        ),
        // 16:9 widescreen crossing right clamp edge.
        (
            (WIDESCREEN_MAX_WORLD_W, BASE_HEIGHT),
            Some(1024.0),
            (416, 241),
            (664, 100),
            (680, 84),
        ),
    ] {
        let mut cam = SmoothCamera::default();
        cam.snap(0x010, start);
        let curr_center = center_for(next, aperture.0, clamp_map_w);

        let vp_before =
            plan_for_smooth_step(&cam, 0x010, next, curr_center, aperture, clamp_map_w, None)
                .expect("before record_tick");
        cam.record_tick(0x010, next);
        let vp_after =
            plan_for_smooth_step(&cam, 0x010, next, curr_center, aperture, clamp_map_w, None)
                .expect("after record_tick");

        assert_eq!(vp_before, vp_after);
        assert_eq!((vp_before.width(), vp_before.height()), expected_size);
        assert!(vp_before.width() <= FieldViewport::MAX_WIDTH);
        assert!(vp_before.height() <= FieldViewport::MAX_HEIGHT);

        for step in 0..=32 {
            let fraction = step as f32 / 32.0;
            let raw = cam.interpolated_center(true, fraction).expect("center");
            let clamped_x = if aperture.0 > BASE_WIDTH
                && let Some(mw) = clamp_map_w
            {
                clamp_widescreen_camera_x(raw.0, aperture.0, mw)
            } else {
                raw.0
            };
            assert!(
                viewport_covers(vp_before, (clamped_x, raw.1), aperture),
                "16px step {start:?}->{next:?} fraction {fraction} center ({clamped_x}, {}) missed {vp_before:?}",
                raw.1
            );
        }
    }
}

#[test]
fn huge_warp_snap_and_map_change_never_double_count_or_fail() {
    let mut cam = SmoothCamera::default();
    cam.snap(0x010, (100, 100));

    // 200px warp on same map snaps before and after `record_tick`.
    let warp_pos = (300, 100);
    let warp_center = center_for(warp_pos, WIDESCREEN_MAX_WORLD_W, Some(1024.0));
    let vp_before = plan_for_smooth_step(
        &cam,
        0x010,
        warp_pos,
        warp_center,
        (WIDESCREEN_MAX_WORLD_W, BASE_HEIGHT),
        Some(1024.0),
        None,
    )
    .expect("warp viewport");
    cam.record_tick(0x010, warp_pos);
    let vp_after = plan_for_smooth_step(
        &cam,
        0x010,
        warp_pos,
        warp_center,
        (WIDESCREEN_MAX_WORLD_W, BASE_HEIGHT),
        Some(1024.0),
        None,
    )
    .expect("warp viewport after record");
    assert_eq!(vp_before, vp_after);
    assert_eq!((vp_before.width(), vp_before.height()), (416, 241));
    assert!(viewport_covers(
        vp_before,
        warp_center,
        (WIDESCREEN_MAX_WORLD_W, BASE_HEIGHT)
    ));

    // Map change with a 2px coordinate delta snaps rather than interpolating across maps.
    let new_map_pos = (302, 100);
    let new_center = center_for(new_map_pos, BASE_WIDTH, None);
    let vp_map_before = plan_for_smooth_step(
        &cam,
        0x011,
        new_map_pos,
        new_center,
        (BASE_WIDTH, BASE_HEIGHT),
        None,
        None,
    )
    .expect("map change viewport");
    cam.record_tick(0x011, new_map_pos);
    let vp_map_after = plan_for_smooth_step(
        &cam,
        0x011,
        new_map_pos,
        new_center,
        (BASE_WIDTH, BASE_HEIGHT),
        None,
        None,
    )
    .expect("map change viewport after record");
    assert_eq!(vp_map_before, vp_map_after);
    assert_eq!(vp_map_before.origin(), (294, 92));

    // Defensive check: direct call with un-snapped >16px endpoints still snaps cleanly.
    let defensive = plan_field_viewport(CanvasViewportRequest {
        verification_neutral: false,
        runtime_camera: (500, 500),
        presentation_center: (660.0, 612.0),
        aperture: (WIDESCREEN_MAX_WORLD_W, BASE_HEIGHT),
        smooth_guard: SmoothViewportGuard::Enabled {
            endpoints: ((260.0, 212.0), (660.0, 612.0)),
        },
        wrapping_bounds: None,
    })
    .expect("defensive snap");
    assert_eq!((defensive.width(), defensive.height()), (416, 241));
    assert!(viewport_covers(
        defensive,
        (660.0, 612.0),
        (WIDESCREEN_MAX_WORLD_W, BASE_HEIGHT)
    ));
}

#[test]
fn fractional_centers_and_widescreen_resizes_stay_within_max_dims_and_stable_per_aperture() {
    for aperture_w in [
        BASE_WIDTH,
        355.55554_f32,
        380.25_f32,
        WIDESCREEN_MAX_WORLD_W,
    ] {
        let mut seen_size = None;
        for offset in [0.0f32, 0.05, 0.12, 0.25, 0.5, 0.75, 0.95] {
            let center = (216.0 + offset, 128.0 + offset);
            let prev = (center.0 - 16.0, center.1 - 16.0);
            let vp = plan_field_viewport(CanvasViewportRequest {
                verification_neutral: false,
                runtime_camera: (56, 16),
                presentation_center: center,
                aperture: (aperture_w, BASE_HEIGHT),
                smooth_guard: SmoothViewportGuard::Enabled {
                    endpoints: (prev, center),
                },
                wrapping_bounds: None,
            })
            .expect("widescreen fractional viewport fits 416x241");
            assert!(vp.width() <= FieldViewport::MAX_WIDTH);
            assert!(vp.height() <= FieldViewport::MAX_HEIGHT);
            if let Some(expected) = seen_size {
                assert_eq!(
                    (vp.width(), vp.height()),
                    expected,
                    "texture size must stay constant across fractional offsets for aperture {aperture_w}"
                );
            } else {
                seen_size = Some((vp.width(), vp.height()));
            }
            assert!(viewport_covers(vp, prev, (aperture_w, BASE_HEIGHT)));
            assert!(viewport_covers(vp, center, (aperture_w, BASE_HEIGHT)));
        }
    }
}

#[test]
fn wrapping_guard_respects_torus_period_and_seam_jumps() {
    // 384x224 wrapping map caps vertical guard to 224 while keeping horizontal smooth guard.
    let vp = plan_field_viewport(CanvasViewportRequest {
        verification_neutral: false,
        runtime_camera: (0, 4),
        presentation_center: (160.0, 116.0),
        aperture: (BASE_WIDTH, BASE_HEIGHT),
        smooth_guard: SmoothViewportGuard::Enabled {
            endpoints: ((156.0, 112.0), (160.0, 116.0)),
        },
        wrapping_bounds: Some((384, 224)),
    })
    .expect("torus-clamped viewport succeeds even when vertical step exceeds 224 height");
    assert_eq!((vp.width(), vp.height()), (337, 224));
    assert!(viewport_covers(
        vp,
        (160.0, 116.0),
        (BASE_WIDTH, BASE_HEIGHT)
    ));
    assert!(viewport_covers(
        vp,
        (156.0, 116.0),
        (BASE_WIDTH, BASE_HEIGHT)
    ));

    // 408x224 wrapping map in 16:9 biases remaining 8px horizontal slack toward `prev`.
    let tight = plan_field_viewport(CanvasViewportRequest {
        verification_neutral: false,
        runtime_camera: (56, 0),
        presentation_center: (216.0, 112.0),
        aperture: (WIDESCREEN_MAX_WORLD_W, BASE_HEIGHT),
        smooth_guard: SmoothViewportGuard::Enabled {
            endpoints: ((200.0, 112.0), (216.0, 112.0)),
        },
        wrapping_bounds: Some((408, 224)),
    })
    .expect("tight 408x224 torus viewport");
    assert_eq!((tight.width(), tight.height()), (408, 224));
    assert_eq!(tight.origin(), (8, 0));
    assert!(viewport_covers(
        tight,
        (216.0, 112.0),
        (WIDESCREEN_MAX_WORLD_W, BASE_HEIGHT)
    ));
    assert!(viewport_covers(
        tight,
        (208.0, 112.0),
        (WIDESCREEN_MAX_WORLD_W, BASE_HEIGHT)
    ));

    // Overworld 4096x4096 wrapping seam jump (4094 -> 0) snaps cleanly and
    // places a negative-origin smooth guard straddling the seam.
    let mut cam = SmoothCamera::default();
    cam.snap(0x020, (4094, 100));
    let seam_center = center_for((0, 100), WIDESCREEN_MAX_WORLD_W, None);
    let seam_vp = plan_for_smooth_step(
        &cam,
        0x020,
        (0, 100),
        seam_center,
        (WIDESCREEN_MAX_WORLD_W, BASE_HEIGHT),
        None,
        Some((4096, 4096)),
    )
    .expect("overworld seam viewport");
    assert_eq!((seam_vp.width(), seam_vp.height()), (416, 241));
    assert!(seam_vp.origin().0 < 0, "guard crosses left wrapping seam");
    assert!(viewport_covers(
        seam_vp,
        seam_center,
        (WIDESCREEN_MAX_WORLD_W, BASE_HEIGHT)
    ));

    // Negative control: aperture wider than wrapping period refuses.
    assert_eq!(
        plan_field_viewport(CanvasViewportRequest {
            verification_neutral: false,
            runtime_camera: (0, 0),
            presentation_center: (160.0, 112.0),
            aperture: (WIDESCREEN_MAX_WORLD_W, BASE_HEIGHT),
            smooth_guard: SmoothViewportGuard::Disabled,
            wrapping_bounds: Some((384, 224)),
        }),
        None
    );
}

#[test]
fn wall_clock_refresh_mid_glide_resize_covers_live_fraction_and_remaining_glide() {
    let mut cam = SmoothCamera::default();
    cam.snap(0x010, (100, 100));
    cam.record_tick(0x010, (104, 100));

    // Initial tick uploaded a 4:3 smooth-guarded viewport.
    let initial_vp = plan_for_smooth_step(
        &cam,
        0x010,
        (104, 100),
        center_for((104, 100), BASE_WIDTH, None),
        (BASE_WIDTH, BASE_HEIGHT),
        None,
        None,
    )
    .expect("initial 4:3 viewport");
    assert_eq!((initial_vp.width(), initial_vp.height()), (337, 241));

    // Mid-glide at fraction=0.25, the window resizes to 16:9 widescreen.
    let mid_raw = cam.interpolated_center(true, 0.25).expect("mid center");
    let mid_center = (
        clamp_widescreen_camera_x(mid_raw.0, WIDESCREEN_MAX_WORLD_W, 1024.0),
        mid_raw.1,
    );
    let wide_aperture = (WIDESCREEN_MAX_WORLD_W, BASE_HEIGHT);
    assert!(
        !viewport_covers(initial_vp, mid_center, wide_aperture),
        "old 4:3 viewport must trigger a wall-clock refresh on 16:9 resize"
    );

    // Wall-clock refresh plans at the live fractional center with active endpoints.
    let refreshed_vp = plan_for_smooth_step(
        &cam,
        0x010,
        (104, 100),
        mid_center,
        wide_aperture,
        Some(1024.0),
        None,
    )
    .expect("refreshed 16:9 viewport");
    assert_eq!((refreshed_vp.width(), refreshed_vp.height()), (416, 241));
    for step in 0..=16 {
        let fraction = step as f32 / 16.0;
        let raw = cam.interpolated_center(true, fraction).expect("center");
        let cx = clamp_widescreen_camera_x(raw.0, WIDESCREEN_MAX_WORLD_W, 1024.0);
        assert!(
            viewport_covers(refreshed_vp, (cx, raw.1), wide_aperture),
            "refreshed viewport {refreshed_vp:?} must cover fraction {fraction}"
        );
    }
}

#[test]
fn invalid_axes_cannot_reuse_a_cached_viewport() {
    let last = FieldViewport::native((0, 0));
    let center = (160.0, 112.0);
    let aperture = (320.0, 224.0);
    for value in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        for (center, aperture) in [
            ((value, center.1), aperture),
            ((center.0, value), aperture),
            (center, (value, aperture.1)),
            (center, (aperture.0, value)),
        ] {
            let request = CanvasViewportRequest {
                verification_neutral: false,
                runtime_camera: (0, 0),
                presentation_center: center,
                aperture,
                smooth_guard: SmoothViewportGuard::Disabled,
                wrapping_bounds: None,
            };
            assert_eq!(plan_field_viewport(request), None);
            assert!(!viewport_covers(last, center, aperture), "{request:?}");
            assert_eq!(
                plan_field_viewport(CanvasViewportRequest {
                    verification_neutral: true,
                    ..request
                }),
                Some(last)
            );
        }
    }
}
