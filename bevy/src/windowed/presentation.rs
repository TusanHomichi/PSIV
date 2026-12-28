//! Windowed Bevy display presentation pass rendering the 320x224
//! [`LivePlanesCamera`] offscreen target through active [`ShaderPreset`]
//! effects (Sharp Bilinear, CRT Subtle/Classic, Composite Dither, Crisp Raw)
//! and outer [`PillarboxStyle`] borders (`Black`, `AlgoStarfield`, `AmbientGlow`).

#[cfg(test)]
mod tests;

use bevy::{
    asset::{RenderAssetUsages, load_internal_asset, uuid_handle},
    camera::{
        ClearColorConfig, CompositingSpace, RenderTarget, ScalingMode, Viewport,
        visibility::RenderLayers,
    },
    image::ImageSampler,
    prelude::*,
    render::{
        RenderApp,
        render_resource::{
            AsBindGroup, Extent3d, ShaderType, TextureDimension, TextureFormat, TextureUsages,
        },
        view::{DebandDither, Msaa, Tonemapping},
    },
    shader::ShaderRef,
    sprite_render::{AlphaMode2d, Material2d, Material2dPlugin},
    window::PrimaryWindow,
};
use kit_bevy_host::DisplayOutputTarget;
use psiv_data::{GraphicsSettings, PillarboxStyle, ShaderPreset};
use psiv_frame::{HEIGHT, WIDTH};
use psiv_shell::backdrop::{STARFIELD_HEIGHT, STARFIELD_WIDTH, build_algo_starfield_rgba};
use psiv_shell::presentation::{
    RectF, ambient_glow_uv_params, pillarbox_style_code, shader_preset_code,
};

use super::WindowViewportPolicy;
use super::settings::compute_window_viewport;
use crate::live_planes::{LivePlanesCamera, LivePlanesResource};
use crate::session_host::HostUpdateSet;

/// Render layer holding the full-screen presentation quad.
pub const PRESENTATION_RENDER_LAYER: usize = 2;

/// Render order placing final shader/pillarbox presentation strictly above
/// [`LivePlanesCamera`] (`0`) and below [`SHELL_UI_CAMERA_ORDER`](crate::shell::SHELL_UI_CAMERA_ORDER) (`10`).
pub const PRESENTATION_CAMERA_ORDER: isize = 5;

const PRESENTATION_SHADER: Handle<Shader> = uuid_handle!("c4f8a21d-6b3e-4c9f-9d12-7e3a5b08f641");

/// Offscreen 320x224 `Rgba8UnormSrgb` target receiving the retail planes before
/// shader upscaling and pillarbox compositing.
#[derive(Resource, Clone)]
pub struct SceneRenderTarget {
    pub image: Handle<Image>,
    pub width: u32,
    pub height: u32,
}

/// Procedural 320x200 `Rgba8Unorm` Algo starfield texture used when
/// [`PillarboxStyle::AlgoStarfield`] is active.
#[derive(Resource, Clone)]
pub struct AlgoStarfieldTexture {
    pub image: Handle<Image>,
}

/// Live shader and pillarbox settings consumed by `sync_presentation_system`.
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisplayPresentationSettings {
    pub shader: ShaderPreset,
    pub pillarbox_style: PillarboxStyle,
    pub scanline_strength_pct: u8,
    pub curvature_pct: u8,
    pub vignette_pct: u8,
    pub neutral: bool,
}

impl DisplayPresentationSettings {
    /// Derives presentation shader/pillarbox settings from `graphics` and `neutral`.
    #[must_use]
    pub const fn from_graphics(graphics: &GraphicsSettings, neutral: bool) -> Self {
        Self {
            shader: graphics.shader,
            pillarbox_style: graphics.pillarbox_style,
            scanline_strength_pct: graphics.scanline_strength_pct,
            curvature_pct: graphics.curvature_pct,
            vignette_pct: graphics.vignette_pct,
            neutral,
        }
    }
}

/// Marker for the final post-process & pillarbox camera (`order = 5`, layer `2`).
#[derive(Component)]
pub struct DisplayPresentationCamera;

/// Marker for the full-screen presentation quad (`Rectangle::new(2.0, 2.0)`).
#[derive(Component)]
pub struct DisplayPresentationQuad;

/// GPU uniform buffer matching `presentation.wgsl::DisplayPresentationUniform`.
#[derive(ShaderType, Clone, Copy, Debug, PartialEq)]
pub struct DisplayPresentationUniform {
    pub dims: Vec4,
    pub playfield_rect: Vec4,
    pub modes: Vec4,
    pub crt_tuning: Vec4,
    pub glow_uv: Vec4,
}

/// Material driving `presentation.wgsl`.
#[derive(Asset, TypePath, AsBindGroup, Debug, Clone)]
pub struct DisplayPresentationMaterial {
    #[texture(0)]
    #[sampler(1)]
    pub scene_texture: Handle<Image>,
    #[texture(2)]
    #[sampler(3)]
    pub starfield_texture: Handle<Image>,
    #[uniform(4)]
    pub uniform: DisplayPresentationUniform,
}

impl Material2d for DisplayPresentationMaterial {
    fn fragment_shader() -> ShaderRef {
        PRESENTATION_SHADER.into()
    }

    fn alpha_mode(&self) -> AlphaMode2d {
        AlphaMode2d::Opaque
    }
}

/// Cached handle and last uploaded uniform/playfield for dirty-checked updates.
#[derive(Resource, Debug, Clone)]
pub struct DisplayPresentationState {
    pub material: Handle<DisplayPresentationMaterial>,
    pub last_uniform: DisplayPresentationUniform,
    pub last_playfield: Option<Viewport>,
    /// Effective neutral-presentation state after accounting for latched
    /// renderer errors (shared with mod overlay quads).
    pub effective_neutral: bool,
}

/// Computes the GPU uniform payload for `output_size`, centered `playfield`,
/// and `settings`.
#[must_use]
pub fn build_presentation_uniform(
    output_size: UVec2,
    playfield: &Viewport,
    settings: DisplayPresentationSettings,
) -> DisplayPresentationUniform {
    let out_w = output_size.x.max(1) as f32;
    let out_h = output_size.y.max(1) as f32;
    let pf_x = playfield.physical_position.x as f32;
    let pf_y = playfield.physical_position.y as f32;
    let pf_w = playfield.physical_size.x.max(1) as f32;
    let pf_h = playfield.physical_size.y.max(1) as f32;

    let (glow_min, glow_max, falloff_span) =
        ambient_glow_uv_params(out_w, out_h, RectF::new(pf_x, pf_y, pf_w, pf_h));

    let effective_shader = if settings.neutral {
        ShaderPreset::CrispRaw
    } else {
        settings.shader
    };
    let effective_pillarbox = if settings.neutral {
        PillarboxStyle::Black
    } else {
        settings.pillarbox_style
    };

    DisplayPresentationUniform {
        dims: Vec4::new(out_w, out_h, WIDTH as f32, HEIGHT as f32),
        playfield_rect: Vec4::new(pf_x, pf_y, pf_w, pf_h),
        modes: Vec4::new(
            shader_preset_code(effective_shader) as f32,
            pillarbox_style_code(effective_pillarbox) as f32,
            if settings.neutral { 1.0 } else { 0.0 },
            falloff_span,
        ),
        crt_tuning: Vec4::new(
            f32::from(settings.scanline_strength_pct.min(100)) / 100.0,
            f32::from(settings.curvature_pct.min(100)) / 100.0,
            f32::from(settings.vignette_pct.min(100)) / 100.0,
            0.0,
        ),
        glow_uv: Vec4::new(glow_min[0], glow_min[1], glow_max[0], glow_max[1]),
    }
}

fn allocate_scene_target_image(images: &mut Assets<Image>) -> Handle<Image> {
    let mut rt = Image::new_fill(
        Extent3d {
            width: WIDTH as u32,
            height: HEIGHT as u32,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        &[0, 0, 0, 255],
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::default(),
    );
    rt.texture_descriptor.usage =
        TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST | TextureUsages::RENDER_ATTACHMENT;
    rt.sampler = ImageSampler::linear();
    images.add(rt)
}

fn allocate_starfield_image(images: &mut Assets<Image>) -> Handle<Image> {
    let rgba = build_algo_starfield_rgba();
    let mut img = Image::new(
        Extent3d {
            width: STARFIELD_WIDTH,
            height: STARFIELD_HEIGHT,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        rgba,
        TextureFormat::Rgba8Unorm,
        RenderAssetUsages::default(),
    );
    img.sampler = ImageSampler::nearest();
    images.add(img)
}

/// Redirects [`LivePlanesCamera`] to an offscreen `320x224` target and mounts
/// [`DisplayPresentationCamera`] plus its shader/pillarbox quad onto `app`.
///
/// # Errors
///
/// Returns an error if `Assets<Image>` or [`LivePlanesCamera`] is absent.
pub fn install_windowed_presentation(
    app: &mut App,
    graphics: &GraphicsSettings,
    neutral: bool,
) -> Result<(), String> {
    app.init_resource::<Assets<Mesh>>();
    app.init_resource::<Assets<DisplayPresentationMaterial>>();
    if app.get_sub_app(RenderApp).is_some() {
        load_internal_asset!(
            app,
            PRESENTATION_SHADER,
            "presentation.wgsl",
            Shader::from_wgsl
        );
        app.add_plugins(Material2dPlugin::<DisplayPresentationMaterial>::default());
    }

    let (scene_image, starfield_image) = {
        let mut images = app
            .world_mut()
            .get_resource_mut::<Assets<Image>>()
            .ok_or_else(|| "missing Assets<Image> resource".to_owned())?;
        (
            allocate_scene_target_image(&mut images),
            allocate_starfield_image(&mut images),
        )
    };

    let output_target = app.world().get_resource::<DisplayOutputTarget>().cloned();
    let output_size = output_target
        .as_ref()
        .map(|target| UVec2::from(target.size()))
        .or_else(|| {
            app.world_mut()
                .query_filtered::<&Window, With<PrimaryWindow>>()
                .single(app.world())
                .ok()
                .map(Window::physical_size)
        })
        .unwrap_or_else(|| UVec2::new(WIDTH as u32, HEIGHT as u32));

    let policy = app
        .world()
        .get_resource::<WindowViewportPolicy>()
        .copied()
        .unwrap_or_default();
    let playfield =
        compute_window_viewport(output_size, policy.aspect, policy.scaling).unwrap_or(Viewport {
            physical_position: UVec2::ZERO,
            physical_size: output_size.max(UVec2::ONE),
            depth: 0.0..1.0,
        });
    let settings = DisplayPresentationSettings::from_graphics(graphics, neutral);
    let initial_uniform = build_presentation_uniform(output_size, &playfield, settings);

    let mesh_handle = app
        .world_mut()
        .resource_mut::<Assets<Mesh>>()
        .add(Rectangle::new(2.0, 2.0));
    let mat_handle = app
        .world_mut()
        .resource_mut::<Assets<DisplayPresentationMaterial>>()
        .add(DisplayPresentationMaterial {
            scene_texture: scene_image.clone(),
            starfield_texture: starfield_image.clone(),
            uniform: initial_uniform,
        });

    {
        let world = app.world_mut();
        let mut live_cam_q = world
            .query_filtered::<(Entity, &mut Camera, &mut Projection), With<LivePlanesCamera>>();
        let Ok((live_cam_entity, mut cam, mut proj)) = live_cam_q.single_mut(world) else {
            return Err("missing LivePlanesCamera entity".to_owned());
        };
        cam.viewport = None;
        *proj = Projection::Orthographic(OrthographicProjection {
            near: crate::live_planes::CAMERA_NEAR,
            far: crate::live_planes::CAMERA_FAR,
            scaling_mode: ScalingMode::Fixed {
                width: WIDTH as f32,
                height: HEIGHT as f32,
            },
            ..OrthographicProjection::default_2d()
        });
        world.entity_mut(live_cam_entity).insert((
            RenderTarget::Image(scene_image.clone().into()),
            RenderLayers::layer(0),
        ));

        let mut disp_cam = world.spawn((
            DisplayPresentationCamera,
            Camera2d,
            CompositingSpace::Srgb,
            Camera {
                order: PRESENTATION_CAMERA_ORDER,
                clear_color: ClearColorConfig::Custom(Color::BLACK),
                ..default()
            },
            Msaa::Off,
            Tonemapping::None,
            DebandDither::Disabled,
            RenderLayers::layer(PRESENTATION_RENDER_LAYER),
            Projection::Orthographic(OrthographicProjection {
                scaling_mode: ScalingMode::Fixed {
                    width: 2.0,
                    height: 2.0,
                },
                ..OrthographicProjection::default_2d()
            }),
        ));
        if let Some(target) = output_target {
            disp_cam.insert(target.render_target());
        }

        world.spawn((
            DisplayPresentationQuad,
            Mesh2d(mesh_handle),
            MeshMaterial2d(mat_handle.clone()),
            Transform::IDENTITY,
            RenderLayers::layer(PRESENTATION_RENDER_LAYER),
        ));
    }

    app.insert_resource(SceneRenderTarget {
        image: scene_image,
        width: WIDTH as u32,
        height: HEIGHT as u32,
    });
    app.insert_resource(AlgoStarfieldTexture {
        image: starfield_image,
    });
    app.insert_resource(settings);
    app.insert_resource(DisplayPresentationState {
        material: mat_handle,
        last_uniform: initial_uniform,
        last_playfield: Some(playfield),
        effective_neutral: settings.neutral,
    });
    app.add_systems(
        Update,
        sync_presentation_system
            .in_set(HostUpdateSet::Present)
            .in_set(super::WindowedPresentSet::SyncPresentation),
    );
    super::mod_presentation::install_mod_presentation(app);
    Ok(())
}

#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct PresentationSyncInputs<'w, 's> {
    windows: Query<'w, 's, &'static Window, With<PrimaryWindow>>,
    output_target: Option<Res<'w, DisplayOutputTarget>>,
    policy: Option<Res<'w, WindowViewportPolicy>>,
    settings: Res<'w, DisplayPresentationSettings>,
    live: Option<Res<'w, LivePlanesResource>>,
    state: ResMut<'w, DisplayPresentationState>,
    materials: ResMut<'w, Assets<DisplayPresentationMaterial>>,
}

pub(super) fn sync_presentation_system(mut inputs: PresentationSyncInputs<'_, '_>) {
    let mut effective_settings = *inputs.settings;
    if inputs
        .live
        .as_deref()
        .is_some_and(|live| live.last_error().is_some())
    {
        effective_settings.neutral = true;
    }
    if inputs.state.effective_neutral != effective_settings.neutral {
        inputs.state.effective_neutral = effective_settings.neutral;
    }

    let Some(output_size) = inputs
        .output_target
        .as_deref()
        .map(|target| UVec2::from(target.size()))
        .or_else(|| {
            inputs
                .windows
                .single()
                .ok()
                .map(|w| w.resolution.physical_size())
        })
    else {
        return;
    };
    let policy = inputs.policy.as_deref().copied().unwrap_or_default();
    let Some(playfield) = compute_window_viewport(output_size, policy.aspect, policy.scaling)
    else {
        return;
    };

    let next_uniform = build_presentation_uniform(output_size, &playfield, effective_settings);
    if inputs.state.last_uniform == next_uniform {
        return;
    }
    if let Some(mut mat) = inputs.materials.get_mut(&inputs.state.material) {
        mat.uniform = next_uniform;
    }
    inputs.state.last_uniform = next_uniform;
    inputs.state.last_playfield = Some(playfield);
}
