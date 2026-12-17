//! PSIV-specific 1:1 nearest sprite display wiring and pixel-comparison helpers
//! layered over `kit-bevy-host`.
//!
//! Shared headless app setup, `DisplayOutputTarget`, `KeyboardEdgeFeeder`,
//! adapter verification, surface upload, and synchronous two-pass RGB24 readback
//! live in `kit_bevy_host`.

use std::num::NonZeroU32;

use bevy::app::PluginGroupBuilder;
use bevy::camera::{ClearColorConfig, ScalingMode};
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use bevy::render::view::{DebandDither, Msaa, Tonemapping};
use bevy::sprite::SpriteAlphaMode;
use psiv_frame::{Frame as PixelFrame, HEIGHT, Rect, WIDTH};

pub use kit_bevy_host::{
    AdapterPolicy, AdapterReceipt, DisplayOutputTarget, HeadlessConfig, HostError,
    KeyboardEdgeFeeder, OffscreenDriver, clear_rgba8_image, copy_rgb, create_rgb_upload_image,
    gpu_image_ready, upload_rgb24_to_rgba8_image,
};

fn disable_headless_audio(plugins: PluginGroupBuilder) -> PluginGroupBuilder {
    plugins.disable::<bevy::audio::AudioPlugin>()
}

/// Offscreen observation must never open the desktop sound device.
pub fn configure_headless_app(app: &mut App, config: HeadlessConfig) -> Result<(), HostError> {
    kit_bevy_host::configure_headless_app_with(app, config, disable_headless_audio)
}

/// CPU-writable source texture uploaded from a software `Frame` (RGBA8 sRGB, nearest).
#[derive(Resource, Clone)]
pub struct FrameTexture {
    pub image: Handle<Image>,
    pub width: NonZeroU32,
    pub height: NonZeroU32,
}

/// Marker for the 1:1 orthographic display camera.
#[derive(Component)]
pub struct OffscreenDisplayCamera;

/// Marker for the single full-frame 1:1 nearest sprite quad.
#[derive(Component)]
pub struct OffscreenFrameSprite;

/// ECS and image-asset counts for leak/stability telemetry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostTelemetry {
    pub spawned_entities: u32,
    pub image_assets: usize,
}

/// Allocates PSIV's `FrameTexture` and installs its 1:1 nearest sprite and
/// orthographic camera `Startup` system onto `app`.
///
/// When `Option<Res<DisplayOutputTarget>>` is present, the camera renders to
/// that shared offscreen image; otherwise it renders to the primary window.
///
/// # Errors
///
/// Returns [`HostError`] if `Assets<Image>` is missing or allocating the CPU
/// upload texture overflows.
pub fn install_sprite_display(
    app: &mut App,
    width: NonZeroU32,
    height: NonZeroU32,
) -> Result<(), HostError> {
    let image = {
        let mut images = app
            .world_mut()
            .get_resource_mut::<Assets<Image>>()
            .ok_or(HostError::MissingResource("Assets<Image>"))?;
        create_rgb_upload_image(&mut images, width, height)?
    };
    app.insert_resource(FrameTexture {
        image,
        width,
        height,
    });
    app.add_systems(Startup, setup_sprite_display);
    Ok(())
}

fn setup_sprite_display(
    mut commands: Commands,
    frame_tex: Res<FrameTexture>,
    output_target: Option<Res<DisplayOutputTarget>>,
) {
    let mut sprite = Sprite::from_image(frame_tex.image.clone());
    sprite.alpha_mode = SpriteAlphaMode::Opaque;
    commands.spawn((OffscreenFrameSprite, sprite, Transform::IDENTITY));

    let (width, height) = output_target
        .as_deref()
        .map_or((frame_tex.width.get(), frame_tex.height.get()), |t| {
            t.size()
        });

    let mut camera = commands.spawn((
        OffscreenDisplayCamera,
        Camera2d,
        Camera {
            order: 0,
            clear_color: ClearColorConfig::Custom(Color::BLACK),
            ..default()
        },
        Msaa::Off,
        Tonemapping::None,
        DebandDither::Disabled,
        Projection::Orthographic(OrthographicProjection {
            scaling_mode: ScalingMode::Fixed {
                width: width as f32,
                height: height as f32,
            },
            ..OrthographicProjection::default_2d()
        }),
    ));
    if let Some(target) = output_target.as_deref() {
        camera.insert(target.render_target());
    }
}

/// Snapshots spawned entity and `Image` asset counts for stability checks.
#[must_use]
pub fn collect_telemetry(app: &App) -> HostTelemetry {
    let world = app.world();
    HostTelemetry {
        spawned_entities: world.entities().count_spawned(),
        image_assets: world.resource::<Assets<Image>>().len(),
    }
}

/// Copies tightly packed straight-alpha RGBA8 bytes (`width * height * 4`) into
/// an existing 2D `Rgba8UnormSrgb` Bevy [`Image`] in place. A channel table
/// remaps RGB on upload, preserving alpha and the original plane bytes.
///
/// Validates descriptor metadata and CPU backing buffer length before taking
/// mutable access so failed uploads never emit `AssetEvent::Modified`.
///
/// # Errors
///
/// Returns [`HostError::SurfaceUpload`] if dimensions overflow, `rgba` length
/// disagrees with `width * height * 4`, the image handle is missing, or the
/// destination descriptor or backing buffer does not match `width x height` 2D
/// `Rgba8UnormSrgb`.
pub fn upload_rgba8_to_image(
    images: &mut Assets<Image>,
    handle: &Handle<Image>,
    width: NonZeroU32,
    height: NonZeroU32,
    rgba: &[u8],
    channels: Option<&[u8; 256]>,
) -> Result<(), HostError> {
    let expected_rgba = (width.get() as usize)
        .checked_mul(height.get() as usize)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| HostError::SurfaceUpload {
            detail: format!(
                "RGBA8 surface dimensions {}x{} overflow byte count",
                width.get(),
                height.get()
            ),
        })?;
    if rgba.len() != expected_rgba {
        return Err(HostError::SurfaceUpload {
            detail: format!(
                "RGBA8 buffer length {} does not match {}x{} ({expected_rgba} bytes)",
                rgba.len(),
                width.get(),
                height.get()
            ),
        });
    }
    let mut image = images
        .get_mut(handle)
        .ok_or_else(|| HostError::SurfaceUpload {
            detail: "destination image asset missing".to_owned(),
        })?;
    let desc = &image.texture_descriptor;
    let expected_size = Extent3d {
        width: width.get(),
        height: height.get(),
        depth_or_array_layers: 1,
    };
    if desc.format != TextureFormat::Rgba8UnormSrgb
        || desc.dimension != TextureDimension::D2
        || desc.size != expected_size
        || desc.sample_count != 1
        || desc.mip_level_count != 1
    {
        return Err(HostError::SurfaceUpload {
            detail: format!(
                "expected 2D Rgba8UnormSrgb {}x{}x1 (samples=1, mips=1), got {:?} {:?} {}x{}x{} (samples={}, mips={})",
                width.get(),
                height.get(),
                desc.dimension,
                desc.format,
                desc.size.width,
                desc.size.height,
                desc.size.depth_or_array_layers,
                desc.sample_count,
                desc.mip_level_count,
            ),
        });
    }
    let Some(len) = image.data.as_deref().map(<[u8]>::len) else {
        return Err(HostError::SurfaceUpload {
            detail: "destination image has no CPU backing buffer".to_owned(),
        });
    };
    if len != expected_rgba {
        return Err(HostError::SurfaceUpload {
            detail: format!(
                "destination RGBA8 buffer length {len} does not match expected {expected_rgba}"
            ),
        });
    }
    if let Some(dst) = image.data.as_deref_mut() {
        if let Some(channels) = channels {
            for (pixel, &[r, g, b, a]) in dst
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(rgba.as_chunks::<4>().0)
            {
                *pixel = [
                    channels[usize::from(r)],
                    channels[usize::from(g)],
                    channels[usize::from(b)],
                    a,
                ];
            }
        } else {
            dst.copy_from_slice(rgba);
        }
    }
    Ok(())
}

/// Compares a covered rectangular region of an expected strict software
/// [`PixelFrame`] against a tightly packed `WIDTH x HEIGHT` RGB24 readback.
///
/// Always checks [`PixelFrame::covered`] first so uncovered pixels can never
/// pass silently.
///
/// # Errors
///
/// Returns a coverage error, length error, or the first mismatched pixel inside
/// `region`.
pub fn verify_covered_rect_exact(
    expected: &PixelFrame,
    actual: &[u8],
    region: Rect,
) -> Result<(), String> {
    expected
        .covered(region)
        .map_err(|e| format!("software frame coverage gap: {e}"))?;
    verify_region(
        expected.rgb(),
        actual,
        WIDTH,
        HEIGHT,
        kit_oracle::Region {
            x: region.x as usize,
            y: region.y as usize,
            width: region.width as usize,
            height: region.height as usize,
        },
    )
}

/// Compares two tightly packed RGB24 buffers for bit-exact equality.
///
/// # Errors
///
/// Returns the first mismatched pixel or a length error.
pub fn verify_rgb24_exact(
    expected: &[u8],
    actual: &[u8],
    width: usize,
    height: usize,
) -> Result<(), String> {
    if width == 0 || height == 0 {
        return Err("zero-sized RGB frame".into());
    }
    verify_region(
        expected,
        actual,
        width,
        height,
        kit_oracle::Region {
            x: 0,
            y: 0,
            width,
            height,
        },
    )
}

fn verify_region(
    expected: &[u8],
    actual: &[u8],
    width: usize,
    height: usize,
    region: kit_oracle::Region,
) -> Result<(), String> {
    let expected = kit_oracle::Rgb24::new(width, height, expected).map_err(|e| e.to_string())?;
    let actual = kit_oracle::Rgb24::new(width, height, actual).map_err(|e| e.to_string())?;
    if let Some(pixel) = expected
        .first_mismatch(actual, region)
        .map_err(|e| e.to_string())?
    {
        return Err(format!(
            "RGB24 pixel mismatch at ({}, {}): expected {:?}, actual {:?}",
            pixel.x, pixel.y, pixel.left, pixel.right
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::camera::RenderTarget;
    use bevy::input::InputPlugin;
    use bevy::time::{TimePlugin, TimeUpdateStrategy};

    #[test]
    fn configure_headless_app_disables_audio_plugin() {
        let config = HeadlessConfig::software_vulkan(
            NonZeroU32::new(320).unwrap(),
            NonZeroU32::new(224).unwrap(),
        );
        // Inspect the exact customization passed by configure_headless_app
        // without adding the render plugins or opening a GPU device.
        let plugins = disable_headless_audio(kit_bevy_host::headless_plugins(&config));
        assert!(!plugins.enabled::<bevy::audio::AudioPlugin>());
        assert!(plugins.enabled::<bevy::render::RenderPlugin>());
    }

    #[test]
    fn copy_rgb_rejects_bad_pitch_or_length() {
        for (len, width, height, pitch) in [
            (7, 1, 2, 4),
            (9, 1, 2, 4),
            (8, 2, 2, 4),
            (0, 0, 1, 0),
            (0, 1, 0, 4),
            (8, 1, 2, usize::MAX),
        ] {
            assert!(copy_rgb(&vec![0; len], width, height, pitch).is_err());
        }
    }

    #[test]
    fn copy_rgb_strips_alpha_and_padding_without_swapping_channels() {
        let bytes = [
            1, 2, 3, 200, 4, 5, 6, 0, 9, 9, 9, 9, 7, 8, 9, 255, 10, 11, 12, 22, 9, 9, 9, 9,
        ];
        assert_eq!(
            copy_rgb(&bytes, 2, 2, 12).unwrap(),
            [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]
        );
    }

    #[test]
    fn verify_rgb24_exact_catches_single_channel_flip_and_zero_width() {
        let reference = vec![10u8, 20, 30, 40, 50, 60, 70, 80, 90, 100, 110, 120];
        assert!(verify_rgb24_exact(&reference, &reference, 2, 2).is_ok());
        assert!(verify_rgb24_exact(&reference, &reference, 0, 2).is_err());
        let mut mutated = reference.clone();
        mutated[7] ^= 1;
        let mismatch = verify_rgb24_exact(&reference, &mutated, 2, 2).unwrap_err();
        assert_eq!(
            mismatch,
            "RGB24 pixel mismatch at (0, 1): expected [70, 80, 90], actual [70, 81, 90]"
        );
        assert!(verify_rgb24_exact(&reference, &mutated[1..], 2, 2).is_err());
    }

    #[test]
    fn keyboard_feeder_delivers_press_and_release_edges_on_same_step() {
        let mut app = App::new();
        app.add_plugins((TimePlugin, InputPlugin))
            .insert_resource(Time::<Fixed>::from_hz(60.0))
            .insert_resource(TimeUpdateStrategy::FixedTimesteps(1));

        let mut feeder = KeyboardEdgeFeeder::new();
        feeder
            .step(&mut app, &[KeyCode::Enter, KeyCode::ArrowRight])
            .unwrap();
        {
            let keys = app.world().resource::<ButtonInput<KeyCode>>();
            assert!(keys.pressed(KeyCode::Enter));
            assert!(keys.just_pressed(KeyCode::Enter));
            assert!(keys.pressed(KeyCode::ArrowRight));
        }

        // Release Enter while keeping ArrowRight held.
        feeder.step(&mut app, &[KeyCode::ArrowRight]).unwrap();
        {
            let keys = app.world().resource::<ButtonInput<KeyCode>>();
            assert!(!keys.pressed(KeyCode::Enter));
            assert!(keys.just_released(KeyCode::Enter));
            assert!(keys.pressed(KeyCode::ArrowRight));
            assert!(!keys.just_pressed(KeyCode::ArrowRight));
        }
    }

    #[test]
    fn upload_rgba8_validates_descriptor_and_copies_straight_alpha() {
        let mut images = Assets::<Image>::default();
        let w = NonZeroU32::new(2).unwrap();
        let h = NonZeroU32::new(1).unwrap();
        let handle = create_rgb_upload_image(&mut images, w, h).unwrap();

        let rgba = [10u8, 20, 30, 0, 40, 50, 60, 128];
        let channels = std::array::from_fn(|i| 255 - i as u8);
        upload_rgba8_to_image(&mut images, &handle, w, h, &rgba, Some(&channels)).unwrap();
        assert_eq!(
            images.get(&handle).unwrap().data.as_deref(),
            Some(&[245, 235, 225, 0, 215, 205, 195, 128][..])
        );
        upload_rgba8_to_image(&mut images, &handle, w, h, &rgba, None).unwrap();
        assert_eq!(
            images.get(&handle).unwrap().data.as_deref(),
            Some(&rgba[..])
        );

        // Wrong byte length or transposed dimensions fail closed.
        assert!(
            upload_rgba8_to_image(&mut images, &handle, w, h, &[0; 4], Some(&channels)).is_err()
        );
        assert!(upload_rgba8_to_image(&mut images, &handle, h, w, &rgba, None).is_err());
    }

    #[test]
    fn verify_covered_rect_exact_enforces_coverage_and_pixel_equality() {
        let mut expected = PixelFrame::new();
        expected.put(2, 3, [11, 22, 33]);
        expected.put(3, 3, [44, 55, 66]);
        let mut actual = expected.rgb().to_vec();
        let covered = Rect::new(2, 3, 2, 1);
        assert!(verify_covered_rect_exact(&expected, &actual, covered).is_ok());
        // Uncovered neighboring pixel fails coverage gate even when actual is black.
        assert!(verify_covered_rect_exact(&expected, &actual, Rect::new(1, 3, 3, 1)).is_err());
        // Flip one bit inside the covered region -> caught at exact coordinate.
        actual[(3 * WIDTH + 3) * 3 + 1] ^= 1;
        let err = verify_covered_rect_exact(&expected, &actual, covered).unwrap_err();
        assert!(err.contains("(3, 3)"), "unexpected error: {err}");
    }

    #[test]
    fn sprite_display_targets_offscreen_image_when_present_and_primary_window_when_absent() {
        let width = NonZeroU32::new(320).unwrap();
        let height = NonZeroU32::new(224).unwrap();
        for offscreen in [false, true] {
            let mut app = App::new();
            app.init_resource::<Assets<Image>>();
            if offscreen {
                DisplayOutputTarget::insert_into(app.world_mut(), width, height).unwrap();
            }
            install_sprite_display(&mut app, width, height).unwrap();
            app.update();

            let world = app.world_mut();
            let mut query = world.query_filtered::<&RenderTarget, With<OffscreenDisplayCamera>>();
            let target = query.single(world).unwrap();
            if offscreen {
                let output = world.resource::<DisplayOutputTarget>().image();
                assert_eq!(target.as_image(), Some(output));
            } else {
                assert!(matches!(
                    target,
                    RenderTarget::Window(bevy::window::WindowRef::Primary)
                ));
            }
        }
    }
}
