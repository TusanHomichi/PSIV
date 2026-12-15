//! Per-frame synchronization of `psiv_frame`'s shared `StagePlane`,
//! `WindowPlane`, `FieldCanvas`, transitions, poison flash, and `display_off`
//! into Bevy's live camera sprites.

use bevy::camera::ClearColorConfig;
use bevy::prelude::*;
use kit_bevy_host::clear_rgba8_image;
use psiv_data::color::cram_rgb;
use psiv_frame::Rect;
use psiv_frame::battle::stage::BattleDriver;
use psiv_frame::display::{
    PresentationStyle, cram_transition_color, display_off_colour, poison_flash_color,
};
use psiv_frame::field::FieldViewport;
use psiv_frame::presenter::CameraTarget;
use psiv_frame::scene::planes::PlaneStatus;
use psiv_frame::software::Unsupported;
use psiv_frame::surface::Sheet;
use psiv_frame::transitions::{PALETTE_LEVELS, TransitionColor, TransitionGeometry, WIPE_RECTS};
use psiv_frame::window_plane::WindowLineOverrides;

use crate::bevy_host::upload_rgba8_to_image;
use crate::session_host::{FULL_RECT, PsivSessionResource};

use super::{
    DISPLAY_OFF_Z, FIELD_PLANE_Z, LivePlaneEntities, LivePlaneTextures, LivePlanesResource,
    PICTURE_PLANE_Z, POISON_FLASH_Z, STAGE_PLANE_Z, WINDOW_PLANE_Z, cover_plane_z,
    psiv_top_left_to_world, surface_camera_center,
};

/// Exclusive `Update` system syncing the shared live planes whenever upload is
/// not deferred and either state is dirty or the presenter drifted out of sync.
pub(crate) fn sync_live_planes_system(world: &mut World) {
    let should_sync = {
        let state = world.resource::<PsivSessionResource>();
        !state.is_upload_deferred() && state.needs_sync()
    };
    if !should_sync {
        return;
    }
    let _ = sync_live_planes_in_world(world);
}

/// Synchronizes `StagePlane`, `PicturePlane`, `FieldCanvas`, `WindowPlane`,
/// transitions, poison flash, `display_off`, and camera coordinates/backdrop
/// directly in `world` without advancing any simulation or presentation clock.
///
/// # Errors
///
/// Fails closed, invalidates caches, clears all four plane textures to
/// transparent, and hides every sprite on stale observations, mid-tick draws,
/// unmounted battles, unsupported modes, or texture upload failures.
pub(crate) fn sync_live_planes_in_world(world: &mut World) -> Result<(), String> {
    let textures = world.resource::<LivePlaneTextures>().clone();
    let entities = *world.resource::<LivePlaneEntities>();
    world.resource_scope(|world, mut state: Mut<PsivSessionResource>| {
        world.resource_scope(|world, mut live: Mut<LivePlanesResource>| {
            if let Err(err) =
                sync_live_planes_checked(world, &mut state, &mut live, &textures, entities)
            {
                return fail_closed(world, &mut state, &mut live, &textures, entities, err);
            }
            Ok(())
        })
    })
}

/// Fails the live-planes display closed for a host-level error (for example a
/// rejected GPU adapter), invalidating caches, clearing all four plane
/// textures to transparent, hiding every sprite, and recording `err`.
pub(crate) fn clear_live_planes_on_error(world: &mut World, err: String) {
    let textures = world.resource::<LivePlaneTextures>().clone();
    let entities = *world.resource::<LivePlaneEntities>();
    world.resource_scope(|world, mut state: Mut<PsivSessionResource>| {
        state.latch_host_error(err.clone());
        world.resource_scope(|world, mut live: Mut<LivePlanesResource>| {
            let _ = fail_closed(world, &mut state, &mut live, &textures, entities, err);
        });
    });
}

fn sync_live_planes_checked(
    world: &mut World,
    state: &mut PsivSessionResource,
    live: &mut LivePlanesResource,
    textures: &LivePlaneTextures,
    entities: LivePlaneEntities,
) -> Result<(), String> {
    if state.take_pending_title_teardown() {
        live.invalidate_all();
        clear_all_plane_images(world, textures);
        hide_all_sprites(world, entities);
    }

    state
        .presenter()
        .validate_capture(state.session())
        .map_err(|error| error.to_string())?;
    if let Some(err) = state.latched_step_error() {
        return Err(err.to_owned());
    }

    let surface_origin = match state.last_camera_target() {
        CameraTarget::Field(x, y)
            if state.session().title().is_none() && !state.presenter().battle_active() =>
        {
            (x, y)
        }
        CameraTarget::BattleOrigin | CameraTarget::Title | CameraTarget::Field(_, _) => (0, 0),
    };
    let style = state.render_options().style;
    live.last_diagnostics.clear();

    let backdrop_rgb = sync_stage_plane(
        world,
        state,
        live,
        textures,
        entities,
        surface_origin,
        style,
    )?;
    update_camera(world, entities.camera, surface_origin, backdrop_rgb, live);
    sync_picture_plane(world, state, live, textures, entities, surface_origin)?;
    sync_field_canvas(world, state, live, textures, entities)?;
    sync_window_plane(world, state, live, textures, entities, surface_origin)?;
    sync_transitions(world, entities.transitions, state, surface_origin, style);
    sync_poison_flash(world, entities.poison_flash, state, surface_origin, style);
    sync_display_off(world, entities.display_off, state, surface_origin);

    live.counters.sync_passes = live.counters.sync_passes.saturating_add(1);
    live.surface_origin = surface_origin;
    live.last_error = None;
    state.record_live_sync_ok(live.counters.total_uploads());
    Ok(())
}

fn sync_stage_plane(
    world: &mut World,
    state: &PsivSessionResource,
    live: &mut LivePlanesResource,
    textures: &LivePlaneTextures,
    entities: LivePlaneEntities,
    surface_origin: (i32, i32),
    style: PresentationStyle,
) -> Result<[u8; 3], String> {
    let on_title = state.session().title().is_some();
    let in_battle = state.presenter().battle_active();
    if !on_title && !in_battle {
        if let Some(&missing_id) = state.presenter().missing_visible_panels().first() {
            let msg = format!("scene panel {missing_id:#05x} is not decoded in the runtime pack");
            live.last_diagnostics.push(msg.clone());
            return Err(msg);
        }
        if state.presenter().missing_visible_text() {
            let msg = "visible plane text entry failed to resolve".to_owned();
            live.last_diagnostics.push(msg.clone());
            return Err(msg);
        }
    }
    let (ready, changed, backdrop_rgb) = {
        let mut source = state.pack();
        let outcome = live.stage_plane.sync_stage(
            state.presenter(),
            state.session(),
            style,
            state.pack(),
            &mut source,
        );
        let errors = outcome.diagnostics.errors;
        live.last_diagnostics.extend(outcome.diagnostics.warnings);
        live.last_diagnostics.extend(errors.iter().cloned());
        if !errors.is_empty() {
            return Err(format!("stage plane sync failed: {}", errors.join("; ")));
        }
        match outcome.status {
            PlaneStatus::Ready { changed, .. } => (true, changed, outcome.backdrop_rgb),
            PlaneStatus::Hidden => {
                if on_title {
                    let msg = "stage plane sync failed: title plane produced no pixels".to_owned();
                    live.last_diagnostics.push(msg.clone());
                    return Err(msg);
                }
                if in_battle {
                    let msg =
                        "stage plane sync failed: active battle stage is not drawable".to_owned();
                    live.last_diagnostics.push(msg.clone());
                    return Err(msg);
                }
                if !state.presenter().panels().visible().is_empty() {
                    let msg =
                        "stage plane sync failed: visible scene panel stack produced no pixels"
                            .to_owned();
                    live.last_diagnostics.push(msg.clone());
                    return Err(msg);
                }
                (false, false, outcome.backdrop_rgb)
            }
        }
    };
    if ready {
        if changed || !live.stage_synced {
            upload_plane_image(world, &textures.stage, textures, live.stage_plane.rgba())?;
            live.stage_synced = true;
            live.counters.stage_uploads = live.counters.stage_uploads.saturating_add(1);
        } else {
            live.counters.skipped_uploads = live.counters.skipped_uploads.saturating_add(1);
        }
        set_sprite_visible_at(
            world,
            entities.stage,
            psiv_top_left_to_world(
                surface_origin.0 as f32,
                surface_origin.1 as f32,
                STAGE_PLANE_Z,
            ),
        );
    } else {
        live.stage_synced = false;
        hide_entity(world, entities.stage);
    }
    Ok(backdrop_rgb)
}

fn sync_picture_plane(
    world: &mut World,
    state: &PsivSessionResource,
    live: &mut LivePlanesResource,
    textures: &LivePlaneTextures,
    entities: LivePlaneEntities,
    surface_origin: (i32, i32),
) -> Result<(), String> {
    let hides_field = state.presenter().hides_field_plane(state.session());
    if !hides_field && let Some(missing) = state.presenter().missing_visible_picture() {
        let msg = format!("scene picture {missing:#08x} is missing prerequisite LoadArt");
        live.last_diagnostics.push(msg.clone());
        return Err(msg);
    }
    let pic_upload = {
        let mut source = state.pack();
        let outcome =
            live.stage_plane
                .sync_picture(state.presenter(), state.session(), &mut source);
        let errors = outcome.diagnostics.errors;
        live.last_diagnostics.extend(outcome.diagnostics.warnings);
        live.last_diagnostics.extend(errors.iter().cloned());
        if !errors.is_empty() {
            return Err(format!("picture plane sync failed: {}", errors.join("; ")));
        }
        match outcome.status {
            PlaneStatus::Ready { surface, changed } => {
                if changed || !live.picture_synced {
                    Some(surface.rgba().to_vec())
                } else {
                    live.counters.skipped_uploads = live.counters.skipped_uploads.saturating_add(1);
                    Some(Vec::new())
                }
            }
            PlaneStatus::Hidden => {
                if !hides_field && let Some(source_id) = state.presenter().picture().visible() {
                    let msg =
                        format!("scene picture {source_id:#08x} is not registered in StagePlane");
                    live.last_diagnostics.push(msg.clone());
                    return Err(msg);
                }
                None
            }
        }
    };
    match pic_upload {
        Some(bytes) => {
            if !bytes.is_empty() {
                upload_plane_image(world, &textures.picture, textures, &bytes)?;
                live.picture_synced = true;
                live.counters.picture_uploads = live.counters.picture_uploads.saturating_add(1);
            }
            set_sprite_visible_at(
                world,
                entities.picture,
                psiv_top_left_to_world(
                    surface_origin.0 as f32,
                    surface_origin.1 as f32,
                    PICTURE_PLANE_Z,
                ),
            );
        }
        None => {
            live.picture_synced = false;
            hide_entity(world, entities.picture);
        }
    }
    Ok(())
}

fn sync_field_canvas(
    world: &mut World,
    state: &PsivSessionResource,
    live: &mut LivePlanesResource,
    textures: &LivePlaneTextures,
    entities: LivePlaneEntities,
) -> Result<(), String> {
    if state.presenter().hides_field_plane(state.session())
        || state.presenter().visuals().vram_blanked()
    {
        hide_entity(world, entities.field);
        return Ok(());
    }
    let Some(mut field) = state.presenter().animated_field(state.session()) else {
        return Err(Unsupported::Stage(
            "presentation state did not sample the field for this session frame".into(),
        )
        .to_string());
    };
    if let Some(pin) = state.render_options().debug_camp_receipt {
        field = field.with_debug_camp_receipt(pin);
    }
    let viewport = FieldViewport::for_session(state.session());
    let render = live
        .field_canvas
        .render_presentation(&field, state.presenter().visuals(), state.pack(), viewport)
        .map_err(|err| err.to_string())?;
    if live.field_canvas.width() != textures.width.get() as usize
        || live.field_canvas.height() != textures.height.get() as usize
    {
        return Err(format!(
            "FieldCanvas size {}x{} does not match allocated texture {}x{}",
            live.field_canvas.width(),
            live.field_canvas.height(),
            textures.width,
            textures.height,
        ));
    }
    if render.redrawn || !live.field_synced {
        upload_plane_image(world, &textures.field, textures, live.field_canvas.rgba())?;
        live.field_synced = true;
        live.counters.field_uploads = live.counters.field_uploads.saturating_add(1);
    } else {
        live.counters.skipped_uploads = live.counters.skipped_uploads.saturating_add(1);
    }
    let (ox, oy) = render.viewport.origin();
    set_sprite_visible_at(
        world,
        entities.field,
        psiv_top_left_to_world(ox as f32, oy as f32, FIELD_PLANE_Z),
    );
    Ok(())
}

fn sync_window_plane(
    world: &mut World,
    state: &PsivSessionResource,
    live: &mut LivePlanesResource,
    textures: &LivePlaneTextures,
    entities: LivePlaneEntities,
    surface_origin: (i32, i32),
) -> Result<(), String> {
    let (ready, changed) = {
        let pack = state.pack();
        let mut decode_errors = Vec::new();
        let outcome = live.window_plane.sync_for_state(
            state.presenter(),
            state.session(),
            &WindowLineOverrides::default(),
            |path| match Sheet::read_rgba(pack, path) {
                Ok(sheet) => Some(sheet),
                Err(err) => {
                    decode_errors.push(format!("window asset {path}: {err}"));
                    None
                }
            },
        );
        let mut errors = outcome.diagnostics.errors;
        if errors.is_empty() {
            errors.extend(decode_errors);
        }
        live.last_diagnostics.extend(outcome.diagnostics.warnings);
        live.last_diagnostics.extend(errors.iter().cloned());
        if !errors.is_empty() {
            return Err(format!("window plane sync failed: {}", errors.join("; ")));
        }
        match outcome.status {
            PlaneStatus::Ready { changed, .. } => (true, changed),
            PlaneStatus::Hidden => (false, false),
        }
    };
    if ready {
        if changed || !live.window_synced {
            upload_plane_image(world, &textures.window, textures, live.window_plane.rgba())?;
            live.window_synced = true;
            live.counters.window_uploads = live.counters.window_uploads.saturating_add(1);
        } else {
            live.counters.skipped_uploads = live.counters.skipped_uploads.saturating_add(1);
        }
        set_sprite_visible_at(
            world,
            entities.window,
            psiv_top_left_to_world(
                surface_origin.0 as f32,
                surface_origin.1 as f32,
                WINDOW_PLANE_Z,
            ),
        );
    } else {
        live.window_synced = false;
        hide_entity(world, entities.window);
    }
    Ok(())
}

fn upload_plane_image(
    world: &mut World,
    handle: &Handle<Image>,
    textures: &LivePlaneTextures,
    rgba: &[u8],
) -> Result<(), String> {
    let mut images = world.resource_mut::<Assets<Image>>();
    upload_rgba8_to_image(&mut images, handle, textures.width, textures.height, rgba)
        .map_err(|err| err.to_string())
}

fn update_camera(
    world: &mut World,
    camera: Entity,
    surface_origin: (i32, i32),
    backdrop_rgb: [u8; 3],
    live: &mut LivePlanesResource,
) {
    let center = surface_camera_center(surface_origin);
    if let Ok(mut entity) = world.get_entity_mut(camera) {
        if let Some(mut transform) = entity.get_mut::<Transform>()
            && transform.translation != center
        {
            transform.translation = center;
        }
        if live.backdrop_rgb != Some(backdrop_rgb)
            && let Some(mut cam) = entity.get_mut::<Camera>()
        {
            let [r, g, b] = backdrop_rgb;
            cam.clear_color = ClearColorConfig::Custom(Color::srgb_u8(r, g, b));
        }
    }
    live.backdrop_rgb = Some(backdrop_rgb);
}

fn sync_transitions(
    world: &mut World,
    entities: [Entity; WIPE_RECTS],
    state: &PsivSessionResource,
    surface_origin: (i32, i32),
    style: PresentationStyle,
) {
    for entity in entities {
        hide_entity(world, entity);
    }
    if state.session().title().is_some() {
        return;
    }
    let Some(transition) = state.presenter().display().transition() else {
        return;
    };
    let Some(visual) = transition.visual() else {
        return;
    };
    if visual.level == 0 {
        return;
    }
    let z = cover_plane_z(transition.kind().plane());
    let color = match visual.color {
        TransitionColor::Black => {
            if visual.level == PALETTE_LEVELS {
                Color::srgba_u8(0, 0, 0, 255)
            } else {
                Color::srgba(
                    0.0,
                    0.0,
                    0.0,
                    f32::from(visual.level) / f32::from(PALETTE_LEVELS),
                )
            }
        }
        TransitionColor::Cram(word) => {
            let [r, g, b, a] = cram_transition_color(cram_rgb(word), style);
            Color::srgba(r, g, b, a)
        }
    };
    let mut rects = [None; WIPE_RECTS];
    match visual.geometry {
        TransitionGeometry::Full => rects[0] = Some(FULL_RECT),
        TransitionGeometry::Band(rect) => rects[0] = Some(rect),
        TransitionGeometry::Wipe(wipe) => {
            for (slot, rect) in rects.iter_mut().zip(wipe.retail_rects()) {
                if rect.width > 0 && rect.height > 0 {
                    *slot = Some(rect);
                }
            }
        }
    }
    for (entity, maybe_rect) in entities.into_iter().zip(rects) {
        if let Some(rect) = maybe_rect {
            set_color_overlay_visible(world, entity, surface_origin, rect, z, color);
        }
    }
}

fn sync_poison_flash(
    world: &mut World,
    entity: Entity,
    state: &PsivSessionResource,
    surface_origin: (i32, i32),
    style: PresentationStyle,
) {
    if state.session().title().is_none()
        && !state.presenter().battle_active()
        && state.presenter().display().poison_flash()
    {
        let [r, g, b, a] = poison_flash_color(style);
        set_color_overlay_visible(
            world,
            entity,
            surface_origin,
            FULL_RECT,
            POISON_FLASH_Z,
            Color::srgba(r, g, b, a),
        );
    } else {
        hide_entity(world, entity);
    }
}

fn sync_display_off(
    world: &mut World,
    entity: Entity,
    state: &PsivSessionResource,
    surface_origin: (i32, i32),
) {
    let applies = state.session().title().is_none()
        && (!state.presenter().battle_active()
            || state.presenter().driver(Some(state.session())) == BattleDriver::GameOverHold);
    if applies && let Some([r, g, b]) = display_off_colour(state.session().runtime().cram()) {
        set_color_overlay_visible(
            world,
            entity,
            surface_origin,
            FULL_RECT,
            DISPLAY_OFF_Z,
            Color::srgba_u8(r, g, b, 255),
        );
    } else {
        hide_entity(world, entity);
    }
}

fn fail_closed(
    world: &mut World,
    state: &mut PsivSessionResource,
    live: &mut LivePlanesResource,
    textures: &LivePlaneTextures,
    entities: LivePlaneEntities,
    err: String,
) -> Result<(), String> {
    live.invalidate_all();
    clear_all_plane_images(world, textures);
    hide_all_sprites(world, entities);
    if let Ok(mut cam_entity) = world.get_entity_mut(entities.camera)
        && let Some(mut cam) = cam_entity.get_mut::<Camera>()
    {
        cam.clear_color = ClearColorConfig::Custom(Color::BLACK);
    }
    live.last_error = Some(err.clone());
    state.record_live_sync_error(&err);
    Err(err)
}

fn clear_all_plane_images(world: &mut World, textures: &LivePlaneTextures) {
    let mut images = world.resource_mut::<Assets<Image>>();
    for handle in textures.handles() {
        let _ = clear_rgba8_image(&mut images, handle, textures.width, textures.height, [0; 4]);
    }
}

fn hide_all_sprites(world: &mut World, entities: LivePlaneEntities) {
    hide_entity(world, entities.picture);
    hide_entity(world, entities.field);
    hide_entity(world, entities.stage);
    hide_entity(world, entities.window);
    for entity in entities.transitions {
        hide_entity(world, entity);
    }
    hide_entity(world, entities.poison_flash);
    hide_entity(world, entities.display_off);
}

fn hide_entity(world: &mut World, id: Entity) {
    if let Ok(mut entity) = world.get_entity_mut(id)
        && let Some(mut vis) = entity.get_mut::<Visibility>()
        && *vis != Visibility::Hidden
    {
        *vis = Visibility::Hidden;
    }
}

fn set_sprite_visible_at(world: &mut World, id: Entity, translation: Vec3) {
    if let Ok(mut entity) = world.get_entity_mut(id) {
        if let Some(mut transform) = entity.get_mut::<Transform>()
            && transform.translation != translation
        {
            transform.translation = translation;
        }
        if let Some(mut vis) = entity.get_mut::<Visibility>()
            && *vis != Visibility::Visible
        {
            *vis = Visibility::Visible;
        }
    }
}

fn set_color_overlay_visible(
    world: &mut World,
    id: Entity,
    surface_origin: (i32, i32),
    rect: Rect,
    z: f32,
    color: Color,
) {
    let translation = psiv_top_left_to_world(
        (surface_origin.0 + rect.x) as f32,
        (surface_origin.1 + rect.y) as f32,
        z,
    );
    let size = Vec2::new(rect.width as f32, rect.height as f32);
    if let Ok(mut entity) = world.get_entity_mut(id) {
        if let Some(mut sprite) = entity.get_mut::<Sprite>() {
            if sprite.color != color {
                sprite.color = color;
            }
            if sprite.custom_size != Some(size) {
                sprite.custom_size = Some(size);
            }
        }
        if let Some(mut transform) = entity.get_mut::<Transform>()
            && transform.translation != translation
        {
            transform.translation = translation;
        }
        if let Some(mut vis) = entity.get_mut::<Visibility>()
            && *vis != Visibility::Visible
        {
            *vis = Visibility::Visible;
        }
    }
}
