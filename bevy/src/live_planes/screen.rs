//! Apply the layers above the window plane in the camera's byte space.
//! A floating-point blend can round its two products separately. Cartridge
//! colours and the software renderer round just once after addition.

use bevy::{
    asset::{load_internal_asset, uuid_handle},
    core_pipeline::{
        Core2d, Core2dSystems,
        fullscreen_material::{FullscreenMaterial, FullscreenMaterialPlugin},
    },
    ecs::{schedule::ScheduleConfigs, system::BoxedSystem},
    prelude::*,
    render::{RenderApp, extract_component::ExtractComponent, render_resource::ShaderType},
    shader::ShaderRef,
};
use psiv_frame::display::{DisplayOverlays, rgba_f32_to_u8};
use psiv_frame::{HEIGHT, Rect, WIDTH};

const SHADER: Handle<Shader> = uuid_handle!("e1155a9c-afbb-4a79-944a-701d79f462bd");

#[derive(Component, Clone, Copy, Default, ExtractComponent, ShaderType)]
#[extract_app(RenderApp)]
pub(super) struct ScreenLayers {
    // The presenter supplies both the order and the colours.
    pub fills: [UVec4; 2],
    pub cover: UVec4,
    pub bounds: UVec4,
    viewport: UVec4,
    surface: UVec4,
}

impl ScreenLayers {
    pub fn display(&mut self, overlays: DisplayOverlays) {
        self.fills = overlays.layers().map(|(_, color)| {
            color.map_or(UVec4::ZERO, |rgba| {
                UVec4::from_array(rgba_f32_to_u8(rgba).map(u32::from))
            })
        });
    }

    pub fn cover(&mut self, rect: Rect, color: [u8; 4]) {
        self.cover = UVec4::from_array(color.map(u32::from));
        self.bounds = UVec4::new(
            rect.x.max(0) as u32,
            rect.y.max(0) as u32,
            rect.x.saturating_add(rect.width).max(0) as u32,
            rect.y.saturating_add(rect.height).max(0) as u32,
        );
    }

    pub fn install(app: &mut App) {
        // Unit tests can install the planes into an ECS world without a GPU.
        if app.get_sub_app(RenderApp).is_none() {
            return;
        }
        load_internal_asset!(app, SHADER, "screen.wgsl", Shader::from_wgsl);
        app.add_plugins(FullscreenMaterialPlugin::<Self>::default());
        // The window can resize in Update even when no session tick ran.
        app.add_systems(Last, Self::position);
    }

    fn position(mut views: Query<(&Camera, &mut Self)>) {
        for (camera, mut layers) in &mut views {
            layers.surface = UVec4::new(WIDTH as u32, HEIGHT as u32, 0, 0);
            layers.viewport = camera.viewport.as_ref().map_or(UVec4::ZERO, |view| {
                let origin = view.physical_position;
                let size = view.physical_size;
                UVec4::new(origin.x, origin.y, size.x, size.y)
            });
        }
    }
}

impl FullscreenMaterial for ScreenLayers {
    fn fragment_shader() -> ShaderRef {
        SHADER.into()
    }

    fn schedule() -> impl bevy::ecs::schedule::ScheduleLabel + Clone {
        Core2d
    }

    fn schedule_configs(system: ScheduleConfigs<BoxedSystem>) -> ScheduleConfigs<BoxedSystem> {
        system.in_set(Core2dSystems::PostProcess)
    }
}
