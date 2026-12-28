//! Bevy presentation-mod host: [`ThemePalette`] (`UiTrustZone` isolation),
//! [`ShaderOverrides`] with Naga WGSL validation + [`ValidateShader::Enabled`],
//! and a live [`Material2d`] fullscreen mod overlay quad (strictly hidden when
//! unmodified so retail rendering stays bit-identical).

use bevy::asset::uuid_handle;
use bevy::camera::visibility::RenderLayers;
use bevy::prelude::*;
use bevy::render::RenderApp;
use bevy::render::render_resource::AsBindGroup;
use bevy::shader::{ShaderRef, ValidateShader};
use bevy::sprite_render::{AlphaMode2d, Material2d, Material2dPlugin};
use kit_bevy_shell::presentation::{ShaderOverrides, ThemePalette};
use kit_ui::ThemeLimits;
use psiv_data::PackOverlay;
use psiv_data::mods::{
    BUILTIN_MOD_OVERLAY_WGSL, MAX_MESH2D_FRAGMENT_INPUT_LOCATION, SLOT_BATTLE_OVERLAY,
    SLOT_POST_CRT, psiv_default_moddable_theme, psiv_default_shader_registry,
    psiv_trusted_overlay_theme, validate_psiv_wgsl_interface,
};

use super::presentation::{
    DisplayPresentationSettings, DisplayPresentationState, PRESENTATION_RENDER_LAYER,
    sync_presentation_system,
};
use crate::live_planes::LivePlanesResource;
use crate::session_host::{HostUpdateSet, PsivSessionResource};

/// Static handle for the `post.crt` mod overlay fragment shader.
pub const MOD_POST_CRT_SHADER: Handle<Shader> =
    uuid_handle!("4a8d2c10-6f71-4e92-b831-0f1e2d3c4b5a");
/// Static handle for the `battle.overlay` mod overlay fragment shader.
pub const MOD_BATTLE_OVERLAY_SHADER: Handle<Shader> =
    uuid_handle!("9b7e3d21-5a40-4c83-9f22-1a2b3c4d5e6f");

/// GPU uniform exposed at `@group(2) @binding(0)` to validated mod overlay
/// fragment shaders (`post.crt` and `battle.overlay`).
#[derive(bevy::render::render_resource::ShaderType, Clone, Copy, Debug, PartialEq)]
pub struct ModOverlayUniform {
    /// `(out_w, out_h, native_w, native_h)`.
    pub dims: Vec4,
    /// `(elapsed_secs, battle_active, 0.0, 0.0)`.
    pub params: Vec4,
}

impl Default for ModOverlayUniform {
    fn default() -> Self {
        Self {
            dims: Vec4::new(320.0, 224.0, 320.0, 224.0),
            params: Vec4::ZERO,
        }
    }
}

/// Live `Material2d` for the `post.crt` mod overlay slot.
#[derive(Asset, TypePath, AsBindGroup, Debug, Clone)]
pub struct PostCrtOverlayMaterial {
    #[uniform(0)]
    pub uniform: ModOverlayUniform,
}

impl Material2d for PostCrtOverlayMaterial {
    fn fragment_shader() -> ShaderRef {
        MOD_POST_CRT_SHADER.into()
    }

    fn alpha_mode(&self) -> AlphaMode2d {
        AlphaMode2d::Blend
    }
}

/// Live `Material2d` for the `battle.overlay` mod overlay slot.
#[derive(Asset, TypePath, AsBindGroup, Debug, Clone)]
pub struct BattleOverlayMaterial {
    #[uniform(0)]
    pub uniform: ModOverlayUniform,
}

impl Material2d for BattleOverlayMaterial {
    fn fragment_shader() -> ShaderRef {
        MOD_BATTLE_OVERLAY_SHADER.into()
    }

    fn alpha_mode(&self) -> AlphaMode2d {
        AlphaMode2d::Blend
    }
}

/// Marker for the `post.crt` mod overlay fullscreen quad.
#[derive(Component)]
pub struct PostCrtOverlayQuad;

/// Marker for the `battle.overlay` mod overlay fullscreen quad.
#[derive(Component)]
pub struct BattleOverlayQuad;

/// Tracks active material handles and validated slot status for mod shader
/// overlay quads.
#[derive(Resource, Debug, Clone)]
pub struct ModOverlayState {
    pub post_crt_material: Handle<PostCrtOverlayMaterial>,
    pub battle_overlay_material: Handle<BattleOverlayMaterial>,
    pub post_crt_active: bool,
    pub battle_overlay_active: bool,
}

/// Builds a Bevy [`Shader`] from validated WGSL with GPU-stage validation
/// explicitly enabled ([`ValidateShader::Enabled`]).
#[must_use]
pub fn build_validated_bevy_shader(wgsl: &str, path: &str) -> Shader {
    let mut shader = Shader::from_wgsl(wgsl.to_owned(), path.to_owned());
    shader.validate_shader = ValidateShader::Enabled;
    shader
}

/// Validates pack-supplied WGSL against Naga's parser, type/safety validator,
/// fragment `@location(0) vec4<f32>` output contract, and `@group(2) @binding(0)`
/// uniform-only pipeline interface contract.
///
/// # Errors
///
/// Returns an actionable reason string when parsing, Naga validation, fragment
/// output typing, or binding layout violates the slot contract.
pub fn validate_wgsl_with_naga(slot_id: &str, wgsl: &str) -> Result<(), String> {
    validate_psiv_wgsl_interface(slot_id, wgsl)?;

    let module = naga::front::wgsl::parse_str(wgsl)
        .map_err(|err| format!("WGSL parse error in `{slot_id}`: {}", err.message()))?;

    let mut validator = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    );
    validator
        .validate(&module)
        .map_err(|err| format!("Naga validation error in `{slot_id}`: {err}"))?;

    // Require exactly one `@fragment` entry point named `fs_main` returning
    // `@location(0) vec4<f32>` and consuming only Mesh2d-compatible fragment inputs.
    let fragment_eps: Vec<&naga::EntryPoint> = module
        .entry_points
        .iter()
        .filter(|e| e.stage == naga::ShaderStage::Fragment)
        .collect();
    if fragment_eps.len() != 1 {
        return Err(format!(
            "slot `{slot_id}` must declare exactly one `@fragment` entry point (`fs_main`), found {}",
            fragment_eps.len()
        ));
    }
    let ep = fragment_eps[0];
    if ep.name != "fs_main" {
        return Err(format!(
            "slot `{slot_id}` requires `@fragment fn fs_main` (found `{}`)",
            ep.name
        ));
    }

    for arg in &ep.function.arguments {
        validate_naga_fragment_input(slot_id, &module, arg.ty, arg.binding.as_ref())?;
    }

    let result = ep.function.result.as_ref().ok_or_else(|| {
        format!("slot `{slot_id}` `fs_main` must return `@location(0) vec4<f32>`")
    })?;
    if !has_location0_vec4_f32(&module, result.ty, result.binding.as_ref()) {
        return Err(format!(
            "slot `{slot_id}` `fs_main` must output `@location(0) vec4<f32>`"
        ));
    }

    // Enforce exact Material2d bind-group interface: only optional
    // `@group(2) @binding(0) var<uniform>` with laid-out byte size <= 32 bytes.
    let mut layouter = naga::proc::Layouter::default();
    layouter
        .update(module.to_ctx())
        .map_err(|err| format!("Naga layout error in `{slot_id}`: {err}"))?;
    let max_uniform_bytes = std::mem::size_of::<ModOverlayUniform>() as u32;

    for (_, var) in module.global_variables.iter() {
        let Some(binding) = &var.binding else {
            continue;
        };
        if binding.group != 2 || binding.binding != 0 {
            return Err(format!(
                "slot `{slot_id}` declares unsupported resource binding `@group({}) @binding({})` (only `@group(2) @binding(0) var<uniform>` is permitted)",
                binding.group, binding.binding
            ));
        }
        if var.space != naga::AddressSpace::Uniform {
            return Err(format!(
                "slot `{slot_id}` `@group(2) @binding(0)` must be `var<uniform>` (found {:?})",
                var.space
            ));
        }
        let size = layouter[var.ty].size;
        if size > max_uniform_bytes {
            return Err(format!(
                "slot `{slot_id}` `@group(2) @binding(0)` uniform size ({size} bytes) exceeds ModOverlayUniform ({max_uniform_bytes} bytes)"
            ));
        }
    }

    Ok(())
}

fn validate_naga_input_binding(
    slot_id: &str,
    module: &naga::Module,
    ty: naga::Handle<naga::Type>,
    binding: Option<&naga::Binding>,
) -> Result<(), String> {
    let type_inner = &module.types[ty].inner;
    match binding {
        Some(naga::Binding::BuiltIn(naga::BuiltIn::Position { .. })) => {
            if is_vec4_f32(module, ty) {
                Ok(())
            } else {
                Err(format!(
                    "slot `{slot_id}` fragment input `@builtin(position)` must have type `vec4<f32>`"
                ))
            }
        }
        Some(naga::Binding::BuiltIn(naga::BuiltIn::FrontFacing)) => {
            if matches!(type_inner, naga::TypeInner::Scalar(naga::Scalar::BOOL)) {
                Ok(())
            } else {
                Err(format!(
                    "slot `{slot_id}` fragment input `@builtin(front_facing)` must have type `bool`"
                ))
            }
        }
        Some(naga::Binding::Location {
            location,
            interpolation,
            sampling,
            ..
        }) => {
            if !matches!(interpolation, None | Some(naga::Interpolation::Perspective)) {
                return Err(format!(
                    "slot `{slot_id}` fragment input `@location({location})` must use perspective interpolation on Rectangle Mesh2d float outputs (found `{interpolation:?}`)"
                ));
            }
            if !matches!(sampling, None | Some(naga::Sampling::Center)) {
                return Err(format!(
                    "slot `{slot_id}` fragment input `@location({location})` must use center sampling on Rectangle Mesh2d float outputs (found `{sampling:?}`)"
                ));
            }
            match *location {
                0 => {
                    if is_vec4_f32(module, ty) {
                        Ok(())
                    } else {
                        Err(format!(
                            "slot `{slot_id}` fragment input `@location(0)` (world_position) must have type `vec4<f32>`"
                        ))
                    }
                }
                1 => {
                    if matches!(
                        type_inner,
                        naga::TypeInner::Vector {
                            size: naga::VectorSize::Tri,
                            scalar: naga::Scalar::F32,
                        }
                    ) {
                        Ok(())
                    } else {
                        Err(format!(
                            "slot `{slot_id}` fragment input `@location(1)` (world_normal) must have type `vec3<f32>`"
                        ))
                    }
                }
                2 => {
                    if matches!(
                        type_inner,
                        naga::TypeInner::Vector {
                            size: naga::VectorSize::Bi,
                            scalar: naga::Scalar::F32,
                        }
                    ) {
                        Ok(())
                    } else {
                        Err(format!(
                            "slot `{slot_id}` fragment input `@location(2)` (uv) must have type `vec2<f32>`"
                        ))
                    }
                }
                other => Err(format!(
                    "slot `{slot_id}` fragment input `@location({other})` exceeds Rectangle Mesh2d vertex outputs (0..={MAX_MESH2D_FRAGMENT_INPUT_LOCATION})"
                )),
            }
        }
        Some(other) => Err(format!(
            "slot `{slot_id}` fragment input uses unsupported binding `{other:?}`"
        )),
        None => Err(format!(
            "slot `{slot_id}` fragment input is missing a valid Rectangle Mesh2d binding"
        )),
    }
}

fn validate_naga_fragment_input(
    slot_id: &str,
    module: &naga::Module,
    ty: naga::Handle<naga::Type>,
    binding: Option<&naga::Binding>,
) -> Result<(), String> {
    if binding.is_some() {
        return validate_naga_input_binding(slot_id, module, ty, binding);
    }
    if let naga::TypeInner::Struct { members, .. } = &module.types[ty].inner {
        for member in members {
            validate_naga_input_binding(slot_id, module, member.ty, member.binding.as_ref())?;
        }
        return Ok(());
    }
    validate_naga_input_binding(slot_id, module, ty, None)
}

fn is_vec4_f32(module: &naga::Module, ty: naga::Handle<naga::Type>) -> bool {
    matches!(
        module.types[ty].inner,
        naga::TypeInner::Vector {
            size: naga::VectorSize::Quad,
            scalar: naga::Scalar::F32,
        }
    )
}

fn is_location0(binding: Option<&naga::Binding>) -> bool {
    matches!(binding, Some(naga::Binding::Location { location: 0, .. }))
}

fn has_location0_vec4_f32(
    module: &naga::Module,
    ty: naga::Handle<naga::Type>,
    binding: Option<&naga::Binding>,
) -> bool {
    if is_location0(binding) && is_vec4_f32(module, ty) {
        return true;
    }
    if let naga::TypeInner::Struct { members, .. } = &module.types[ty].inner {
        return members
            .iter()
            .any(|m| is_location0(m.binding.as_ref()) && is_vec4_f32(module, m.ty));
    }
    false
}

/// Installs [`ThemePalette`], [`ShaderOverrides`], validated overlay shaders,
/// and the hidden-by-default [`PostCrtOverlayQuad`] / [`BattleOverlayQuad`]
/// `Material2d` quads onto `app`.
pub fn install_mod_presentation(app: &mut App) {
    app.init_resource::<Assets<Mesh>>();
    app.init_resource::<Assets<Shader>>();
    app.init_resource::<Assets<PostCrtOverlayMaterial>>();
    app.init_resource::<Assets<BattleOverlayMaterial>>();
    if app.get_sub_app(RenderApp).is_some() {
        app.add_plugins((
            Material2dPlugin::<PostCrtOverlayMaterial>::default(),
            Material2dPlugin::<BattleOverlayMaterial>::default(),
        ));
    }

    {
        let mut shaders = app.world_mut().resource_mut::<Assets<Shader>>();
        let _ = shaders.insert(
            &MOD_POST_CRT_SHADER,
            build_validated_bevy_shader(BUILTIN_MOD_OVERLAY_WGSL, "psiv://builtin/post.crt.wgsl"),
        );
        let _ = shaders.insert(
            &MOD_BATTLE_OVERLAY_SHADER,
            build_validated_bevy_shader(
                BUILTIN_MOD_OVERLAY_WGSL,
                "psiv://builtin/battle.overlay.wgsl",
            ),
        );
    }

    let palette = ThemePalette::new(psiv_trusted_overlay_theme(), psiv_default_moddable_theme());
    let mut shader_overrides = ShaderOverrides::new();
    *shader_overrides.registry_mut() = psiv_default_shader_registry();
    app.insert_resource(palette);
    app.insert_resource(shader_overrides);

    let mesh_handle = app
        .world_mut()
        .resource_mut::<Assets<Mesh>>()
        .add(Rectangle::new(2.0, 2.0));
    let post_mat = app
        .world_mut()
        .resource_mut::<Assets<PostCrtOverlayMaterial>>()
        .add(PostCrtOverlayMaterial {
            uniform: ModOverlayUniform::default(),
        });
    let battle_mat = app
        .world_mut()
        .resource_mut::<Assets<BattleOverlayMaterial>>()
        .add(BattleOverlayMaterial {
            uniform: ModOverlayUniform::default(),
        });

    {
        let world = app.world_mut();
        world.spawn((
            PostCrtOverlayQuad,
            Mesh2d(mesh_handle.clone()),
            MeshMaterial2d(post_mat.clone()),
            Transform::from_xyz(0.0, 0.0, 0.5),
            Visibility::Hidden,
            RenderLayers::layer(PRESENTATION_RENDER_LAYER),
        ));
        world.spawn((
            BattleOverlayQuad,
            Mesh2d(mesh_handle),
            MeshMaterial2d(battle_mat.clone()),
            Transform::from_xyz(0.0, 0.0, 0.6),
            Visibility::Hidden,
            RenderLayers::layer(PRESENTATION_RENDER_LAYER),
        ));
    }

    app.insert_resource(ModOverlayState {
        post_crt_material: post_mat,
        battle_overlay_material: battle_mat,
        post_crt_active: false,
        battle_overlay_active: false,
    });

    if let Some(pack) = app
        .world()
        .get_resource::<PsivSessionResource>()
        .map(|s| s.pack().clone())
    {
        apply_pack_presentation(app.world_mut(), &pack);
    }

    app.add_systems(
        Update,
        sync_mod_overlay_system
            .after(sync_presentation_system)
            .in_set(HostUpdateSet::Present)
            .in_set(super::WindowedPresentSet::SyncPresentation),
    );
}

/// Applies `pack`'s compiled theme overlay (to `UiTrustZone::Moddable` only!)
/// and Naga-validated shader overrides to the live Bevy world.
///
/// Any shader failing Naga validation calls
/// [`ShaderOverrides::mark_compile_failed`] and reverts fail-closed to the
/// built-in passthrough shader with the overlay quad hidden.
pub fn apply_pack_presentation(world: &mut World, pack: &PackOverlay) {
    let pres = pack.compiled_presentation();

    if let Some(mut palette) = world.get_resource_mut::<ThemePalette>() {
        palette.reset_mod_overlay();
        if let Err(errs) = palette.apply_mod_overlay(&pres.theme, &ThemeLimits::default()) {
            eprintln!("mod theme rejected (keeping default moddable theme): {errs:?}");
        }
    }

    let mut overrides = ShaderOverrides::new();
    *overrides.registry_mut() = pres.shaders.clone();

    for slot_id in [SLOT_POST_CRT, SLOT_BATTLE_OVERLAY] {
        let candidate = overrides
            .resolve(slot_id)
            .and_then(|res| res.owner.map(|_| res.wgsl.to_owned()));
        if let Some(wgsl) = candidate
            && let Err(reason) = validate_wgsl_with_naga(slot_id, &wgsl)
        {
            eprintln!("mod shader `{slot_id}` rejected by Naga: {reason}");
            let _ = overrides.mark_compile_failed(slot_id, reason);
        }
    }

    let post_resolved = overrides.resolve(SLOT_POST_CRT);
    let post_active = post_resolved.as_ref().is_some_and(|r| r.owner.is_some());
    let post_wgsl = post_resolved
        .map(|r| r.wgsl.to_owned())
        .unwrap_or_else(|| BUILTIN_MOD_OVERLAY_WGSL.to_owned());

    let battle_resolved = overrides.resolve(SLOT_BATTLE_OVERLAY);
    let battle_active = battle_resolved.as_ref().is_some_and(|r| r.owner.is_some());
    let battle_wgsl = battle_resolved
        .map(|r| r.wgsl.to_owned())
        .unwrap_or_else(|| BUILTIN_MOD_OVERLAY_WGSL.to_owned());

    if let Some(mut shaders) = world.get_resource_mut::<Assets<Shader>>() {
        let _ = shaders.insert(
            &MOD_POST_CRT_SHADER,
            build_validated_bevy_shader(&post_wgsl, "psiv://mod/post.crt.wgsl"),
        );
        let _ = shaders.insert(
            &MOD_BATTLE_OVERLAY_SHADER,
            build_validated_bevy_shader(&battle_wgsl, "psiv://mod/battle.overlay.wgsl"),
        );
    }

    if let Some(mut state) = world.get_resource_mut::<ModOverlayState>() {
        state.post_crt_active = post_active;
        state.battle_overlay_active = battle_active;
    }

    world.insert_resource(overrides);
}

#[derive(bevy::ecs::system::SystemParam)]
struct ModOverlaySyncInputs<'w, 's> {
    time: Option<Res<'w, Time>>,
    settings: Option<Res<'w, DisplayPresentationSettings>>,
    display_state: Option<Res<'w, DisplayPresentationState>>,
    live: Option<Res<'w, LivePlanesResource>>,
    session: Option<Res<'w, PsivSessionResource>>,
    state: Option<Res<'w, ModOverlayState>>,
    post_mats: ResMut<'w, Assets<PostCrtOverlayMaterial>>,
    battle_mats: ResMut<'w, Assets<BattleOverlayMaterial>>,
    post_quad: Query<
        'w,
        's,
        &'static mut Visibility,
        (With<PostCrtOverlayQuad>, Without<BattleOverlayQuad>),
    >,
    battle_quad: Query<
        'w,
        's,
        &'static mut Visibility,
        (With<BattleOverlayQuad>, Without<PostCrtOverlayQuad>),
    >,
}

fn sync_mod_overlay_system(mut inputs: ModOverlaySyncInputs<'_, '_>) {
    let Some(state) = inputs.state.as_deref() else {
        return;
    };
    let effective_neutral = inputs
        .display_state
        .as_deref()
        .is_some_and(|ds| ds.effective_neutral)
        || inputs.settings.as_deref().is_some_and(|s| s.neutral)
        || inputs
            .live
            .as_deref()
            .is_some_and(|live| live.last_error().is_some());
    let dims = inputs
        .display_state
        .as_deref()
        .map_or(Vec4::new(320.0, 224.0, 320.0, 224.0), |ds| {
            ds.last_uniform.dims
        });
    let in_battle = inputs
        .session
        .as_deref()
        .is_some_and(PsivSessionResource::battle_presentation_active);
    let elapsed = inputs.time.as_deref().map_or(0.0, Time::elapsed_secs);
    let uniform = ModOverlayUniform {
        dims,
        params: Vec4::new(elapsed, if in_battle { 1.0 } else { 0.0 }, 0.0, 0.0),
    };

    let show_post = state.post_crt_active && !effective_neutral;
    let show_battle = state.battle_overlay_active && in_battle && !effective_neutral;

    if show_post && let Some(mut mat) = inputs.post_mats.get_mut(&state.post_crt_material) {
        mat.uniform = uniform;
    }
    if show_battle && let Some(mut mat) = inputs.battle_mats.get_mut(&state.battle_overlay_material)
    {
        mat.uniform = uniform;
    }

    for mut vis in &mut inputs.post_quad {
        *vis = if show_post {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
    }
    for mut vis in &mut inputs.battle_quad {
        *vis = if show_battle {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
    }
}

#[cfg(test)]
#[path = "mod_presentation_tests.rs"]
mod tests;
