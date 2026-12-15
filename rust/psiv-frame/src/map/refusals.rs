//! Map-effect and camera refusal checks shared by strict verification layers
//! and live presentation canvases.

use psiv_core::{Camera, CameraEdges, CameraPlane};
use psiv_data::{MapUpdate, UpdateProgram};
use psiv_runtime::{EffectOutcome, MapUpdateView, Runtime, Session};

use crate::animation::FieldAnimation;
use crate::software::{FieldLayerGate, Unsupported, refuse_field_layer_with_gate};

/// Refuses a map effect or camera state that the map pictures cannot represent,
/// used by strict verification draws and checked as a coverage gate by live
/// presentation canvases.
pub(crate) fn field_map_effect_refusal(runtime: &Runtime) -> Result<(), Unsupported> {
    let programs = runtime
        .map_record()
        .and_then(|record| record.map_updates.as_deref())
        .unwrap_or_default();
    if let Some(what) = effect_refusal(runtime.map_effects(), runtime.map_updates(), programs)
        .or_else(|| camera_refusal(runtime.camera()))
    {
        return Err(Unsupported::Effect(what));
    }
    Ok(())
}

/// Checks map effects and camera plane alignment for live presentation:
/// unrenderable active-plane geometry still refuses with
/// [`Unsupported::Effect`], while unmodeled map effects (`Tunnels`, `Scroll`,
/// unsupported updates, unresolved layout writes, undecoded entries) and
/// split/mismatched FG/BG planes return `Ok(true)` so live presentation keeps
/// rendering the active camera plane into RGBA8 while withholding strict
/// verification coverage.
pub(crate) fn field_map_effect_gap(runtime: &Runtime) -> Result<bool, Unsupported> {
    if let Some(what) = active_camera_geometry_refusal(runtime.camera()) {
        return Err(Unsupported::Effect(what));
    }
    Ok(field_map_effect_refusal(runtime).is_err())
}

/// Refuses a session whose map planes cannot be drawn ([`super::map_layer`]'s
/// refusals), shared by [`super::field_pictures`] and cached field canvases.
pub(crate) fn field_map_refusal(
    session: &Session,
    animation: Option<&FieldAnimation>,
) -> Result<(), Unsupported> {
    field_map_refusal_with_gate(session, animation, FieldLayerGate::Standard)
}

pub(crate) fn field_map_refusal_with_gate(
    session: &Session,
    animation: Option<&FieldAnimation>,
    gate: FieldLayerGate,
) -> Result<(), Unsupported> {
    refuse_field_layer_with_gate(session, animation, gate)?;
    let runtime = session.runtime();
    if !runtime.cram().display {
        return Err(Unsupported::Overlay("the backdrop of a blanked display"));
    }
    field_map_effect_refusal(runtime)
}

/// What of the map's effects and updates the pictures cannot show, if
/// anything. Scroll writes report only the latest call, so refuse those
/// programs by kind. The runtime retains belt blits and the art frame.
pub(super) fn effect_refusal(
    effects: &EffectOutcome,
    updates: &MapUpdateView,
    programs: &[MapUpdate],
) -> Option<String> {
    if let Some(update) = updates.unsupported.first() {
        return Some(format!(
            "map update {:#04x}, which needs {}",
            update.index, update.missing
        ));
    }
    let gaps = [
        (
            effects.unresolved_layout_writes > 0,
            "layout writes the pack has not resolved",
        ),
        (
            effects.undecoded_entries > 0,
            "map effect entries the pack has not decoded",
        ),
        (
            programs.iter().any(|update| {
                matches!(
                    update.program,
                    UpdateProgram::Tunnels | UpdateProgram::Scroll { .. }
                )
            }),
            "line scroll",
        ),
    ];
    gaps.into_iter()
        .find(|(active, _)| *active)
        .map(|(_, what)| what.to_owned())
}

/// Refuses an active camera plane whose wrapping extent is empty (cannot be
/// sampled modulo zero). Unlike [`camera_refusal`], split FG/BG planes or
/// mismatched non-active plane rules stay renderable in live presentation.
pub(crate) fn active_camera_geometry_refusal(camera: &Camera) -> Option<String> {
    let bounds = camera.bounds_on(camera.active_plane());
    if bounds.edges == CameraEdges::Wrapping && (bounds.width <= 0 || bounds.height <= 0) {
        return Some("a wrapping map with empty extent".to_owned());
    }
    None
}

/// What of the camera the pictures cannot show, if anything: they hold both
/// planes together, so foreground and background must share position, edge
/// rule, and (when wrapping) a positive map extent.
pub(crate) fn camera_refusal(camera: &Camera) -> Option<String> {
    let (fg, bg) = (CameraPlane::Foreground, CameraPlane::Background);
    if camera.position_on(fg) != camera.position_on(bg) {
        return Some(format!(
            "the planes scrolled apart (foreground {:?}, background {:?})",
            camera.position_on(fg),
            camera.position_on(bg)
        ));
    }
    let (fg_bounds, bg_bounds) = (camera.bounds_on(fg), camera.bounds_on(bg));
    if fg_bounds.edges != bg_bounds.edges {
        return Some(format!(
            "planes with different edge rules (foreground {:?}, background {:?})",
            fg_bounds.edges, bg_bounds.edges
        ));
    }
    if fg_bounds.edges == CameraEdges::Wrapping {
        if fg_bounds.width != bg_bounds.width || fg_bounds.height != bg_bounds.height {
            return Some(format!(
                "wrapping planes with different extents (foreground {}x{}, background {}x{})",
                fg_bounds.width, fg_bounds.height, bg_bounds.width, bg_bounds.height
            ));
        }
        if fg_bounds.width <= 0 || fg_bounds.height <= 0 {
            return Some("a wrapping map with empty extent".to_owned());
        }
    }
    None
}
