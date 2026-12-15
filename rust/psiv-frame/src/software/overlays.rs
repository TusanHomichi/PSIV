//! Observed field overlay composition: shop/inn, Hunter's Guild board, ship
//! destination screen (including post-reload landing place names), overworld
//! planet map, and camp menu.
//!
//! Each screen reuses `CampChrome`, `overview::world_map`,
//! `DestinationPicture` / `DestinationState`, `job_board_visible` and
//! `WindowLine` palette rules from `psiv-frame`, following `psiv-godot`'s
//! `Field` layer order (z-index 1000 creation order, `DISPLAY_OFF_Z = 1001`,
//! and `CoverPlane::AboveWindows = 1100`) and `Session::activity` gates.

use std::sync::Arc;

use psiv_data::{PackOverlay, ShipMenu};
use psiv_runtime::{CampPage, DestinationPhase, DestinationView, Session, WorldMapView};

use crate::animation::{AnimatedField, FieldAnimation};
use crate::camp::{DestinationPicture, DestinationState, job_board_visible};
use crate::display::{CoverPlane, display_off_colour};
use crate::frame::{Frame, HEIGHT, WIDTH};
use crate::surface::{Sheet, Surface};
use crate::window::{
    GUILD_CLOSED_LINE, GUILD_DONE_LINE, Quad, WINDOW_LINE, WindowLine, rasterize, unlit_line,
};

use super::{CampAssets, Renderer, Unsupported, above_windows, refuse_unsupported};

/// Whether a field-layer check is for a standalone layer draw, for the field
/// plane underneath a reconciled partial `CoverPlane::AboveWindows` band
/// inside [`Renderer::render_field`], or for the `z = 5` field plane inside
/// [`Renderer::compose_frame`] (which composes scene planes, opening, credits,
/// text and `AboveWindows` covers itself).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FieldLayerGate {
    /// Standalone `map_layer`, `field_layer`, `field_sprites`, `FieldCanvas`,
    /// or `render_field` without an active `AboveWindows` band.
    Standard,
    /// Underlying field layer composed beneath an already-reconciled partial
    /// `CoverPlane::AboveWindows` band inside [`Renderer::render_field`].
    UnderAboveWindowsBand,
    /// Field layer composed inside whole-frame [`Renderer::compose_frame`],
    /// where active scenes, blanked maps and `AboveWindows` covers are handled
    /// by the surrounding composer.
    WholeFrame {
        /// A known lower picture and backdrop paint outside the map too.
        picture_visible: bool,
    },
}

impl FieldLayerGate {
    pub(crate) fn composes_scene(self) -> bool {
        matches!(self, Self::WholeFrame { .. })
    }
}

/// Refuses modes that never belong to the observed field path.
pub(super) fn refuse_non_field_modes(session: &Session) -> Result<(), Unsupported> {
    let modes = [
        (session.title().is_some(), "title"),
        (session.game_over_active(), "game over"),
        (session.battle_active(), "battle"),
    ];
    if let Some((_, mode)) = modes.into_iter().find(|(active, _)| *active) {
        return Err(Unsupported::Mode(mode));
    }
    Ok(())
}

/// Refuses modes and overlays that never belong to a standalone field layer.
fn refuse_always_unsupported(session: &Session) -> Result<(), Unsupported> {
    refuse_non_field_modes(session)?;
    let runtime = session.runtime();
    let overlays = [
        (
            runtime.event_battle_entry_band().is_some(),
            "a battle's entry band",
        ),
        (
            runtime.battle_entry_screen().is_some(),
            "a battle's entry screen",
        ),
    ];
    if let Some((_, overlay)) = overlays.into_iter().find(|(active, _)| *active) {
        return Err(Unsupported::Overlay(overlay));
    }
    Ok(())
}

/// Classification of `session.flight_view()` for whole-frame composition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FlightOverlay<'a> {
    /// Neither an in-flight planet screen nor a post-reload arrival window is active.
    None,
    /// Post-`FieldReload` landing place-name window (`FieldRoutine_PlaceName`,
    /// `ps4.asm:136552-136646`) over the reloaded field.
    Arrival(&'a str),
    /// In-flight planet screen (`loc_64C1E`, `ps4.asm:134644-134714`), whose
    /// lower planet background/sprites (`loc_643B8`, `loc_644AE`) and Plane A
    /// scroll (`Camera_X_Pos_FG`) are not modelled in the pack.
    InFlight,
}

/// Classifies `session.flight_view()` into none, post-reload arrival window, or
/// in-flight planet/caption state.
pub(super) fn flight_overlay(session: &Session) -> FlightOverlay<'_> {
    let Some(flight) = session.flight_view() else {
        return FlightOverlay::None;
    };
    if flight.caption.is_some() {
        return FlightOverlay::InFlight;
    }
    match flight.arrival.as_deref() {
        Some(name) => FlightOverlay::Arrival(name),
        None => FlightOverlay::InFlight,
    }
}

/// Returns the post-reload arrival place name when `session.flight_view()`
/// holds only a `PlaceNameWindow` label; refuses any in-flight planet or
/// caption presentation as [`Unsupported::Mode("flight")`].
pub(super) fn arrival_label(session: &Session) -> Result<Option<&str>, Unsupported> {
    match flight_overlay(session) {
        FlightOverlay::None => Ok(None),
        FlightOverlay::Arrival(name) => Ok(Some(name)),
        FlightOverlay::InFlight => Err(Unsupported::Mode("flight")),
    }
}

/// Whether an active scene has no unmodeled cutscene planes, map blanks,
/// walking/animated scene cast actors or scene-created temporary objects.
fn is_clean_field_scene(session: &Session, anim: &FieldAnimation) -> bool {
    let runtime = session.runtime();
    !anim.scene_presentation_dirty
        && !runtime.scene_created_field_objects()
        && !runtime
            .scene_actor_draws()
            .iter()
            .any(|actor| actor.is_walking() || actor.animation.is_some())
}

/// Refuses a session whose underlying field layer (`map_layer`, `field_layer`,
/// `field_sprites`, `FieldCanvas`) cannot be drawn.
///
/// Bare snapshots (`animation == None`) keep the strict refusal rules: active
/// scenes, shop, job board, destination, world map and flight are all refused.
/// Observed fields (`animation == Some(_)`) also allow field-underneath shop,
/// clean guild-board scenes and post-`FieldReload` landing arrival windows.
pub(crate) fn refuse_field_layer_with_gate(
    session: &Session,
    animation: Option<&FieldAnimation>,
    gate: FieldLayerGate,
) -> Result<(), Unsupported> {
    let Some(anim) = animation else {
        refuse_unsupported(session, true)?;
        if session.runtime().scene_active() {
            return Err(Unsupported::Overlay(
                "a scene, whose planes the shell blanks and replaces",
            ));
        }
        return Ok(());
    };
    let runtime = session.runtime();
    match gate {
        FieldLayerGate::Standard => refuse_always_unsupported(session)?,
        FieldLayerGate::UnderAboveWindowsBand => {
            refuse_non_field_modes(session)?;
            let Some(visual) = above_windows::resolve(runtime, anim.display.transition())? else {
                return Err(Unsupported::Overlay("a battle entry cover"));
            };
            if visual.is_opaque_full_screen() {
                return Err(Unsupported::Overlay("a battle's entry screen"));
            }
        }
        FieldLayerGate::WholeFrame { .. } => {
            refuse_non_field_modes(session)?;
        }
    }
    let arrival = arrival_label(session)?;
    if session.destination_view().is_some() {
        return Err(Unsupported::Mode("destination menu"));
    }
    if session.world_map_view().is_some() {
        return Err(Unsupported::Mode("world map"));
    }
    if anim.faulted {
        return Err(Unsupported::Overlay(
            "a faulted scene with retained visibility",
        ));
    }
    if runtime.scene_active() && !gate.composes_scene() {
        let panel_cutscene = runtime
            .scene_event()
            .is_some_and(|event| event.0 & 0x8000 != 0);
        let clean = is_clean_field_scene(session, anim);
        let allowed = (session.job_board_view().is_some() && !panel_cutscene && clean)
            || (arrival.is_some() && anim.field_reloaded && clean)
            || (gate == FieldLayerGate::UnderAboveWindowsBand
                && !panel_cutscene
                && clean
                && !anim.scene_window);
        if !allowed {
            return Err(Unsupported::Overlay(if panel_cutscene {
                "a panel cutscene"
            } else {
                "a scene, whose planes the shell blanks and replaces"
            }));
        }
    }
    Ok(())
}

/// Composes an observed field with live sprite playback, covers, dialogue,
/// shop/inn, destination (including post-reload landing place names), world
/// map, guild board, camp menu, VDP display-off state and observed pre-load
/// `CoverPlane::AboveWindows` battle entry covers.
pub(super) fn render_field(
    renderer: &Renderer,
    field: &AnimatedField<'_>,
    pack: &PackOverlay,
) -> Result<Frame, Unsupported> {
    let session = field.session;
    let runtime = session.runtime();
    let anim = field.animation;

    refuse_non_field_modes(session)?;
    let cover = anim.display.transition();
    let above_windows = above_windows::resolve(runtime, cover)?;
    let lower_cover = cover.filter(|cover| cover.kind().plane() != CoverPlane::AboveWindows);

    let arrival = arrival_label(session)?;
    if anim.faulted {
        return Err(Unsupported::Overlay(
            "a faulted scene with retained visibility",
        ));
    }

    // Full-screen opaque `CoverPlane::AboveWindows` (`z_index = 1100`, e.g.,
    // `TransitionKind::Screen`) completely occludes every lower layer,
    // including active/panel scenes, windows (`z = 1000`) and `display_off`
    // (`z = 1001`).
    if let Some(visual) = above_windows.filter(|visual| visual.is_opaque_full_screen()) {
        return Ok(above_windows::apply(Frame::new(), Some(visual)));
    }

    let dest = DestinationState::from_session(session);
    let has_dialogue = runtime.dialogue_view().is_some();
    let has_shop = session.shop_view().is_some();
    let has_destination_page = dest.page.is_some();
    let has_arrival = arrival.is_some();
    let has_destination = dest.is_visible();
    let has_world_map = session.world_map_view().is_some();
    let has_job_board_mode = session.job_board_view().is_some();
    let has_job_board_visible = job_board_visible(session.job_board_view());
    let has_camp = session.camp_view().is_some();

    let panel_cutscene = runtime
        .scene_event()
        .is_some_and(|event| event.0 & 0x8000 != 0);
    let clean = is_clean_field_scene(session, anim);
    let clean_field_scene = !panel_cutscene && clean;

    // Without an `AboveWindows` cover, preserve the existing strict scene
    // refusals before `display_off` and lower layers.
    if above_windows.is_none() {
        if anim.scene_window {
            return Err(Unsupported::Overlay(
                "active or retained scene presentation",
            ));
        }
        if runtime.scene_active() {
            let allowed = has_destination_page
                || (has_job_board_mode && clean_field_scene)
                || (has_arrival && anim.field_reloaded && clean);
            if !allowed {
                return Err(Unsupported::Overlay(if panel_cutscene {
                    "a panel cutscene"
                } else {
                    "active or retained scene presentation"
                }));
            }
        }
    }

    // `DISPLAY_OFF_Z = 1001` sits above every z-index 1000 field display and
    // below `CoverPlane::AboveWindows` (`z_index = 1100`).
    if let Some(rgb) = display_off_colour(runtime.cram()) {
        let mut frame = Frame::new();
        frame.fill(rgb);
        return Ok(above_windows::apply(frame, above_windows));
    }

    if anim.display.poison_flash() {
        for (active, label) in [
            (has_dialogue, "a dialogue during a poison flash"),
            (has_shop, "a shop window during a poison flash"),
            (
                has_destination,
                "a destination screen during a poison flash",
            ),
            (has_world_map, "a world map during a poison flash"),
            (has_job_board_visible, "a guild board during a poison flash"),
            (has_camp, "a camp menu during a poison flash"),
        ] {
            if active {
                return Err(Unsupported::Overlay(label));
            }
        }
        let mut frame = Frame::new();
        frame.fill([255, 0, 0]);
        return Ok(above_windows::apply(frame, above_windows));
    }

    let modal_count = usize::from(has_shop)
        + usize::from(has_destination)
        + usize::from(has_world_map)
        + usize::from(has_job_board_visible)
        + usize::from(has_camp);
    if modal_count > 1 {
        return Err(Unsupported::Overlay(
            "multiple modal overlays at z-index 1000",
        ));
    }
    if has_dialogue && (has_camp || has_shop || has_destination || has_world_map) {
        return Err(Unsupported::Overlay(
            "a modal overlay with a dialogue window",
        ));
    }

    // Full-screen opaque z-index 1000 displays completely occlude the field
    // and any lower scene or transition covers, while sitting below
    // `CoverPlane::AboveWindows` (`z_index = 1100`).
    if let Some((view, picture)) = dest.page {
        let frame = render_destination_page(renderer, session, view, picture, arrival)?;
        return Ok(above_windows::apply(frame, above_windows));
    }
    if let Some(view) = session.world_map_view() {
        let frame = render_world_map(renderer, session, &view, pack)?;
        return Ok(above_windows::apply(frame, above_windows));
    }

    // Field-underneath path in `psiv-godot`'s `Field::ready()` z-index order:
    // Field (`z = 5`) -> lower covers (`z = 25`/`600`) ->
    // Dialogue -> Shop -> Destination arrival -> JobBoard -> Camp (`z = 1000`) ->
    // `CoverPlane::AboveWindows` (`z = 1100`).
    //
    // Under a partial `AboveWindows` band, if unmodeled scene/cutscene planes
    // (`z = 550`) sit below `z = 1000`, leave those lower pixels uncovered
    // rather than guessing them; opaque windows (`z = 1000`) and the band
    // (`z = 1100`) still cover only their own pixels.
    let mut frame = if above_windows.is_some() {
        let can_draw_field = !anim.scene_window && (!runtime.scene_active() || clean_field_scene);
        if can_draw_field {
            Frame::from_layer(field.field_layer_under_above_windows(pack)?)
        } else {
            Frame::new()
        }
    } else {
        Frame::from_layer(field.field_layer(pack)?)
    };
    if let Some(visual) = lower_cover.and_then(crate::transitions::Transition::visual) {
        visual.draw(&mut frame);
    }
    let frame = renderer.with_dialogue(session, frame)?;
    let frame = render_shop(renderer, session, pack, frame)?;
    let frame = render_destination_arrival(renderer, session, arrival, frame)?;
    let frame = render_job_board(renderer, session, frame)?;
    let frame = render_camp(renderer, session, frame)?;
    Ok(above_windows::apply(frame, above_windows))
}

fn camp_assets(renderer: &Renderer) -> Result<&CampAssets, Unsupported> {
    renderer
        .camp
        .as_ref()
        .map_err(|error| Unsupported::Art(error.0.clone()))
}

pub(super) fn render_shop(
    renderer: &Renderer,
    session: &Session,
    pack: &PackOverlay,
    mut frame: Frame,
) -> Result<Frame, Unsupported> {
    let Some(view) = session.shop_view() else {
        return Ok(frame);
    };
    let camp = camp_assets(renderer)?;
    let portrait = match view.counter.portrait_png.as_deref() {
        Some(path) => Some(Arc::new(
            Sheet::read_indexed(pack, path).map_err(|error| Unsupported::Art(error.0))?,
        )),
        None => None,
    };
    let quads = camp.chrome.shop(view, portrait.as_ref());
    let line = renderer.window_line(WINDOW_LINE, session.runtime().cram(), None);
    composite_quads(&mut frame, &quads, line.as_ref(), "shop")?;
    Ok(frame)
}

pub(super) fn render_job_board(
    renderer: &Renderer,
    session: &Session,
    mut frame: Frame,
) -> Result<Frame, Unsupported> {
    let Some(view) = session.job_board_view() else {
        return Ok(frame);
    };
    if !job_board_visible(Some(view)) {
        return Ok(frame);
    }
    let camp = camp_assets(renderer)?;
    let runtime = session.runtime();
    let guild = runtime
        .data()
        .guild()
        .ok_or_else(|| Unsupported::Art("guild board data missing".into()))?;
    let quads = camp.chrome.guild_board(guild, view);
    if !quads.missing_names.is_empty() {
        return Err(Unsupported::Art(format!(
            "guild board rows {:?} have no job name",
            quads.missing_names
        )));
    }
    let cram = runtime.cram();
    // Exact `JobBoardScreen::layers()` child order: Window (line 2),
    // Done (line 1), Closed (line 3).
    for (layer_quads, cram_line, label) in [
        (&quads.window, WINDOW_LINE, "guild board window"),
        (&quads.done, GUILD_DONE_LINE, "guild board done rows"),
        (&quads.closed, GUILD_CLOSED_LINE, "guild board closed rows"),
    ] {
        let line = renderer.window_line(cram_line, cram, unlit_line(cram_line, Some(guild)));
        composite_quads(&mut frame, layer_quads, line.as_ref(), label)?;
    }
    Ok(frame)
}

fn validate_destination_windows(
    menu: &ShipMenu,
    view: Option<&DestinationView>,
    arrival: Option<&str>,
) -> Result<(), Unsupported> {
    const PROMPT_WINDOW: u8 = 5;
    if view.is_some_and(|view| view.phase == DestinationPhase::Fading) {
        return Ok(());
    }
    if let Some(name) = arrival {
        if menu.place_window(name.chars().count()).is_none() {
            return Err(Unsupported::Art(format!(
                "destination menu has no place window for {name:?}"
            )));
        }
        return Ok(());
    }
    let Some(view) = view else {
        return Ok(());
    };
    if (view.prompt_columns > 0 || view.phase != DestinationPhase::Opening)
        && menu.window(PROMPT_WINDOW).is_none()
    {
        return Err(Unsupported::Art(format!(
            "destination menu has no prompt window {PROMPT_WINDOW}"
        )));
    }
    if !view.rows.is_empty() && (view.list_columns > 0 || view.phase != DestinationPhase::Opening) {
        let list_id = view.rows.len() as u8 + PROMPT_WINDOW;
        if menu.window(list_id).is_none() {
            return Err(Unsupported::Art(format!(
                "destination menu has no list window {list_id}"
            )));
        }
        if view.phase != DestinationPhase::Opening {
            for &world in &view.rows {
                if menu.name(world).is_none() {
                    return Err(Unsupported::Art(format!(
                        "destination menu has no name for world {world}"
                    )));
                }
            }
        }
    }
    Ok(())
}

pub(super) fn render_destination_page(
    renderer: &Renderer,
    session: &Session,
    view: &DestinationView,
    picture: DestinationPicture,
    arrival: Option<&str>,
) -> Result<Frame, Unsupported> {
    let camp = camp_assets(renderer)?;
    let runtime = session.runtime();
    let menu = runtime
        .data()
        .ship_menu()
        .ok_or_else(|| Unsupported::Art("ship destination menu data missing".into()))?;
    let pixels = picture.rgba(menu).ok_or_else(|| {
        Unsupported::Art(format!(
            "destination menu has no background for cover set {}",
            picture.covers()
        ))
    })?;
    let mut frame = frame_from_opaque_rgba(&pixels, "destination background")?;
    validate_destination_windows(menu, Some(view), arrival)?;
    let quads = camp.chrome.destination(menu, Some(view), arrival);
    let line = renderer.window_line(WINDOW_LINE, runtime.cram(), None);
    composite_quads(&mut frame, &quads, line.as_ref(), "destination")?;
    Ok(frame)
}

pub(super) fn render_destination_arrival(
    renderer: &Renderer,
    session: &Session,
    arrival: Option<&str>,
    mut frame: Frame,
) -> Result<Frame, Unsupported> {
    let Some(name) = arrival else {
        return Ok(frame);
    };
    let camp = camp_assets(renderer)?;
    let runtime = session.runtime();
    let menu = runtime
        .data()
        .ship_menu()
        .ok_or_else(|| Unsupported::Art("ship destination menu data missing".into()))?;
    validate_destination_windows(menu, None, Some(name))?;
    let quads = camp.chrome.destination(menu, None, Some(name));
    let line = renderer.window_line(WINDOW_LINE, runtime.cram(), None);
    composite_quads(&mut frame, &quads, line.as_ref(), "destination arrival")?;
    Ok(frame)
}

pub(super) fn render_world_map(
    renderer: &Renderer,
    session: &Session,
    view: &WorldMapView,
    pack: &PackOverlay,
) -> Result<Frame, Unsupported> {
    let camp = camp_assets(renderer)?;
    let picture = Sheet::read_rgba(pack, &view.png).map_err(|error| Unsupported::Art(error.0))?;
    let plane = crate::overview::world_map(view, Some(&picture));
    let mut frame = frame_from_opaque_rgba(plane.rgba(), "world map")?;
    let quads = camp.chrome.world_label(view);
    let line = renderer.window_line(WINDOW_LINE, session.runtime().cram(), None);
    composite_quads(&mut frame, &quads, line.as_ref(), "world map label")?;
    Ok(frame)
}

pub(super) fn render_camp(
    renderer: &Renderer,
    session: &Session,
    mut frame: Frame,
) -> Result<Frame, Unsupported> {
    let Some(view) = session.camp_view() else {
        return Ok(frame);
    };
    let camp = camp_assets(renderer)?;
    if view.page == CampPage::Status
        && view
            .teardown
            .as_ref()
            .is_none_or(|teardown| teardown.view().open.len() == teardown.stack().len())
    {
        if let Some(error) = &camp.characters_error {
            return Err(Unsupported::Art(error.0.clone()));
        }
        if let Some(character) = view.snapshot.party.get(view.status_selection)
            && let Some(error) = camp.portrait_errors.get(&character.id)
        {
            return Err(Unsupported::Art(error.0.clone()));
        }
    }
    let quads = camp.menu.draw_list(view, &camp.chrome);
    let line = renderer.window_line(WINDOW_LINE, session.runtime().cram(), None);
    composite_quads(&mut frame, &quads, line.as_ref(), "camp")?;
    Ok(frame)
}

/// Fills a full `320x224` [`Frame`] from an opaque RGBA8 buffer, refusing
/// wrong dimensions or non-opaque pixels rather than fabricating coverage.
pub(super) fn frame_from_opaque_rgba(pixels: &[u8], label: &str) -> Result<Frame, Unsupported> {
    let expected = WIDTH * HEIGHT * 4;
    if pixels.len() != expected {
        return Err(Unsupported::Art(format!(
            "{label} has {} bytes, expected {expected}",
            pixels.len()
        )));
    }
    let mut frame = Frame::new();
    for (at, &[r, g, b, alpha]) in pixels.as_chunks::<4>().0.iter().enumerate() {
        if alpha != 255 {
            return Err(Unsupported::Art(format!(
                "non-opaque pixel (alpha {alpha}) on {label}"
            )));
        }
        frame.put((at % WIDTH) as i32, (at / WIDTH) as i32, [r, g, b]);
    }
    Ok(frame)
}

/// Rasterizes `quads` into a transparent window plane and composites opaque
/// pixels onto `frame` through `line`.
fn composite_quads(
    frame: &mut Frame,
    quads: &[Quad],
    line: Option<&WindowLine>,
    label: &str,
) -> Result<(), Unsupported> {
    if quads.is_empty() {
        return Ok(());
    }
    let mut plane = Surface::default();
    rasterize(quads, &mut plane).map_err(|(src, dest)| {
        Unsupported::Art(format!("{label} blit {src} at {dest} leaves its sheet"))
    })?;
    composite_window(frame, &plane, line)
}

/// Composites a transparent window [`Surface`] onto `frame` using Godot's
/// [`WindowLine`] colour rule: transparent pixels preserve the field and its
/// coverage, opaque pixels write recoloured pixels and cover them, and partial
/// alpha is refused rather than guessed.
fn composite_window(
    frame: &mut Frame,
    plane: &Surface,
    line: Option<&WindowLine>,
) -> Result<(), Unsupported> {
    for (at, &[r, g, b, alpha]) in plane.rgba().as_chunks::<4>().0.iter().enumerate() {
        match alpha {
            0 => continue,
            255 => {
                let rgb = [r, g, b];
                let colour = line.map_or(rgb, |line| line.recolor(rgb));
                frame.put((at % WIDTH) as i32, (at / WIDTH) as i32, colour);
            }
            _ => {
                return Err(Unsupported::Art(format!(
                    "translucent pixel (alpha {alpha}) on the window plane"
                )));
            }
        }
    }
    Ok(())
}
