//! Unified whole-frame composition over immutable [`PresentationState`] and
//! reusable [`RenderCaches`], matching `psiv-godot`'s exact retail z-order
//! stack (#886):
//!
//! 1. VDP backdrop clear (`CRAM[0]` when live, else black; Sega blue ramp on title)
//! 2. `z = 1`: `PicturePlane` (`ScenePictureLayer`, plane-A scene picture under field sprites)
//! 3. `z = 5`: `FieldCanvas` (map base, belts, sprites, priority overlay)
//! 4. `z = 25`: `CoverPlane::Field` (`Doorway`, `SceneStart`)
//! 5. `z = 550`: shared `StagePlane` — `TitleArt` (when on title), `Stage`
//!    battle / loading / defeat-hold plane (when battle active), or the
//!    cutscene + text stack (`OpeningPlane` -> `CreditsCompositor` ->
//!    `ScenePanels` -> `SceneWindow` -> `RedFlash` -> `TextPlaneRenderer`;
//!    in-flight captions stay refused while lower flight planes are unmodelled)
//! 6. `z = 600`: `CoverPlane::Scene` (`GameStart`, `SceneFadeIn`, `SceneFadeOut`)
//! 7. `z = 1000`: shared `WindowPlane` (`Dialogue`/`Choice` -> `Shop` ->
//!    `Destination` -> `WorldMap` -> `JobBoard` -> `Camp`) followed by poison flash at `z = 1001`
//! 8. `z = 1002`: `display_off` (`CRAM[0]` when `cram.live && !cram.display`)
//! 9. `z = 1100`: `CoverPlane::AboveWindows` (`Band`, `Screen`)
//!
//! All draws borrow `&PresentationState` immutably, guaranteeing zero clock
//! mutation and repeatable/skippable bit-identical frames while preserving
//! strict refusals for unobserved, stale, faulted or undecoded surfaces.

use psiv_data::PackOverlay;
use psiv_runtime::Session;

use crate::camp::{DestinationState, job_board_visible};
use crate::display::{CoverPlane, rgba_f32_to_u8};
use crate::field::FieldViewport;
use crate::frame::{Frame, HEIGHT, Rect, WIDTH};
use crate::presenter::PresentationState;
use crate::scene::planes::{PlaneStatus, stage_colour};
use crate::stage_plane::{ComposePolicy, CutsceneTarget, compose_cutscene_and_text};
use crate::surface::Surface;
use crate::transitions::Transition;

use super::caches::{RenderCaches, RenderOptions};
use super::{Renderer, Unsupported, above_windows, overlays};

const FULL_RECT: Rect = Rect::new(0, 0, WIDTH as i32, HEIGHT as i32);

impl PresentationState {
    /// Check the observation before either a software draw or a host readback.
    /// This checks the source frame only. Asset loading, composition and pixel
    /// coverage still have to succeed independently.
    ///
    /// # Errors
    ///
    /// Returns [`Unsupported`] for an unobserved step, a mismatched session,
    /// or a field that could not supply its current presentation.
    pub fn validate_capture(&self, session: &Session) -> Result<(), Unsupported> {
        let snap = self.observed_snapshot(session).ok_or_else(|| {
            Unsupported::Stage("presentation state is not observed for this session frame".into())
        })?;
        if session.title().is_some() || self.battle_active() {
            return Ok(());
        }
        overlays::refuse_non_field_modes(session)?;
        if !snap.field_sampled() {
            return Err(Unsupported::Stage(
                "presentation state did not sample the field for this session frame".into(),
            ));
        }
        if self.animation().faulted {
            return Err(Unsupported::Overlay(
                "a faulted scene with retained visibility",
            ));
        }

        Ok(())
    }
}

/// Composes one full retail 320×224 [`Frame`] from an immutable observed
/// [`PresentationState`], mutable [`RenderCaches`], live [`Session`] and active
/// [`PackOverlay`].
///
/// Drawing never mutates `state`, `session` or any observer clock. Every
/// visible plane reuses existing `psiv-frame` software compositors in exact
/// retail z-order. Unobserved, stale, faulted, conflicting or undecoded
/// surfaces are refused with [`Unsupported`], and uncertain pixels remain
/// uncovered in [`Frame::covered`].
pub(super) fn compose_frame(
    renderer: &Renderer,
    state: &PresentationState,
    caches: &mut RenderCaches,
    session: &Session,
    pack: &PackOverlay,
    options: RenderOptions,
) -> Result<Frame, Unsupported> {
    state.validate_capture(session)?;
    let runtime = session.runtime();
    let credits_view = runtime.ending_credits();

    caches.ensure_configured(runtime.dialogue_pack(), pack)?;
    caches.reconcile(state, credits_view.is_some());

    // A title or battle frame alone cannot account for retained planes
    // above it. A plane-A picture is below both and can remain resident.
    if (session.title().is_some() || state.battle_active())
        && state.shows_foreground(credits_view.is_some())
    {
        return Err(Unsupported::Overlay(
            "a retained scene above title or battle",
        ));
    }

    // Title mode (`z = 89/92`): full-screen opaque title plane.
    if session.title().is_some() {
        if state.battle_active() {
            return Err(Unsupported::Mode("battle"));
        }
        return renderer.render(session);
    }

    // Active battle, battle loading sweep or battle defeat-hold (`z = 100`).
    if state.battle_active() {
        let observed = state.observed_battle(session).ok_or_else(|| {
            Unsupported::Stage("battle stage is out of sync with this session frame".into())
        })?;
        return renderer.render_battle_with_style(&observed, state.display(), options.style);
    }

    let cover = state.display().transition();
    let above = above_windows::resolve(runtime, cover)?;
    let field_cover = cover.filter(|transition| transition.kind().plane() == CoverPlane::Field);
    let scene_cover = cover.filter(|transition| transition.kind().plane() == CoverPlane::Scene);

    // `CoverPlane::AboveWindows` (`z = 1100`): when opaque and full-screen
    // (e.g. `TransitionKind::Screen` in Retail style), it completely occludes
    // every lower plane including `display_off` and in-flight screens.
    if let Some(visual) = above.filter(|visual| visual.is_opaque_full_screen_for(options.style)) {
        return Ok(above_windows::apply_with_style(
            Frame::new(),
            Some(visual),
            options.style,
        ));
    }

    // `DISPLAY_OFF_Z = 1002`: solid CRAM[0] over the windows and flash
    // (including in-flight setup and fade-out dark frames), beneath
    // `CoverPlane::AboveWindows` (`z = 1100`).
    let overlays = state.display_overlays(session, options.style);
    if let Some(rgb) = overlays.display_off {
        let mut frame = Frame::new();
        frame.fill(rgb);
        return Ok(above_windows::apply_with_style(frame, above, options.style));
    }

    let dest = DestinationState::from_session(session);
    let has_dialogue = runtime.dialogue_view().is_some();
    let has_shop = session.shop_view().is_some();
    let has_destination = dest.is_visible();
    let has_world_map = session.world_map_view().is_some();
    let has_job_board_visible = job_board_visible(session.job_board_view());
    let has_camp = session.camp_view().is_some();
    let poison = overlays.poison_flash.map(rgba_f32_to_u8);

    let scene_cover_visual = scene_cover.and_then(Transition::visual);
    let opaque_scene_cover =
        scene_cover_visual.filter(|visual| visual.is_opaque_full_screen_for(options.style));

    // In-flight planet screens (`loc_64C1E`, `ps4.asm:134644-134714`) do not
    // yet carry the cartridge's planet background/sprites (`loc_643B8`,
    // `loc_644AE`) or `Camera_X_Pos_FG` horizontal scroll. Compose only when
    // an opaque full-screen `CoverPlane::Scene` (`z = 600`) completely hides
    // `z <= 560` without conflicting `z = 1000` overlays; otherwise refuse
    // strictly rather than marking omitted lower planes covered.
    let arrival = match overlays::flight_overlay(session) {
        overlays::FlightOverlay::None => None,
        overlays::FlightOverlay::Arrival(name) => Some(name),
        overlays::FlightOverlay::InFlight => {
            if poison.is_some() {
                return Err(Unsupported::Overlay(
                    "a flight screen during a poison flash",
                ));
            }
            if opaque_scene_cover.is_none()
                || has_dialogue
                || has_shop
                || has_destination
                || has_world_map
                || has_job_board_visible
                || has_camp
            {
                return Err(Unsupported::Mode("flight"));
            }
            None
        }
    };

    if let Some(poison_rgba) = poison {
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
        if poison_rgba[3] == 255 {
            let mut frame = Frame::new();
            frame.fill([poison_rgba[0], poison_rgba[1], poison_rgba[2]]);
            return Ok(above_windows::apply_with_style(frame, above, options.style));
        }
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

    // Full-screen opaque `z = 1000` displays occlude `z < 1000`.
    if let Some((view, picture)) = dest.page {
        let frame = overlays::render_destination_page(renderer, session, view, picture, arrival)?;
        return Ok(above_windows::apply_with_style(frame, above, options.style));
    }
    if let Some(view) = session.world_map_view() {
        let frame = overlays::render_world_map(renderer, session, &view, pack)?;
        return Ok(above_windows::apply_with_style(frame, above, options.style));
    }

    let mut frame = Frame::new();

    if let Some(visual) = opaque_scene_cover {
        // An opaque full-screen `CoverPlane::Scene` (`z = 600`) completely
        // hides every lower layer (`z <= 560`).
        visual.draw_with_style(&mut frame, options.style);
    } else {
        // Opaque full-screen `z = 550` planes (`OpeningPlane` / `CreditsCompositor`)
        // completely occlude `z <= 25` (backdrop, picture, field, Field cover).
        let opaque_cutscene_stage = state.opening_visible() || credits_view.is_some();

        if !opaque_cutscene_stage {
            // z = 0..5: VDP backdrop, plane-A scene picture (`z = 1`), and
            // `FieldCanvas` (`z = 5`).
            compose_lower_field_and_picture(state, caches, session, pack, options, &mut frame)?;

            // z = 25: `CoverPlane::Field` (`Doorway`, `SceneStart`).
            if let Some(visual) = field_cover.and_then(Transition::visual) {
                visual.draw_with_style(&mut frame, options.style);
            }
        }

        // z = 550..560: shared stage cutscene + text compositor
        // (OpeningPlane -> CreditsCompositor -> ScenePanels -> SceneWindow ->
        // RedFlash -> TextPlaneRenderer).
        let mut pack_source = pack;
        compose_cutscene_and_text(
            state,
            &mut caches.scene,
            session,
            options.style,
            &mut pack_source,
            ComposePolicy::Strict,
            &mut frame,
        )?;

        // z = 600: `CoverPlane::Scene` (`GameStart`, `SceneFadeIn`, `SceneFadeOut`).
        if let Some(visual) = scene_cover_visual {
            visual.draw_with_style(&mut frame, options.style);
        }
    }

    // z = 1000: Field overlays in `Field::ready()` creation order:
    // Dialogue -> Shop -> Destination arrival -> JobBoard -> Camp -> poison flash.
    let frame = renderer.with_dialogue(session, frame)?;
    let frame = overlays::render_shop(renderer, session, pack, frame)?;
    let frame = overlays::render_destination_arrival(renderer, session, arrival, frame)?;
    let frame = overlays::render_job_board(renderer, session, frame)?;
    let mut frame = overlays::render_camp(renderer, session, frame)?;
    if let Some(poison_rgba) = poison {
        frame.blend_rect(FULL_RECT, poison_rgba);
    }

    // z = 1100: `CoverPlane::AboveWindows` (`Band`, `Screen`).
    Ok(above_windows::apply_with_style(frame, above, options.style))
}

fn compose_lower_field_and_picture(
    state: &PresentationState,
    caches: &mut RenderCaches,
    session: &Session,
    pack: &PackOverlay,
    options: RenderOptions,
    frame: &mut Frame,
) -> Result<(), Unsupported> {
    if let Some(missing) = state.missing_visible_picture() {
        return Err(Unsupported::Art(format!(
            "scene picture {missing:#08x} is missing prerequisite LoadArt"
        )));
    }
    let visuals = state.visuals();
    let has_picture = state.picture().visible().is_some();

    if !visuals.map_visible() || has_picture {
        // VDP backdrop clear (`CRAM[0]` when live, else black) sits behind
        // blanked map planes and plane-A scene pictures.
        frame.fill(stage_colour(Some(state.cram())));
    }

    // z = 1: `ScenePictureLayer`.
    if let Some(source_id) = state.picture().visible() {
        match caches
            .scene
            .picture
            .sync(Some(state.cram()), pack)
            .map_err(|error| Unsupported::Art(error.0))?
        {
            PlaneStatus::Ready { surface, .. } => frame.composite_surface(surface),
            PlaneStatus::Hidden => {
                return Err(Unsupported::Art(format!(
                    "scene picture {source_id:#08x} is not registered in render caches"
                )));
            }
        }
    }

    // z = 5: `FieldCanvas` (skipped when `InitVramAndCram` blanked VRAM so
    // neither map nor sprites draw).
    if state.shows_field_canvas(session) {
        let mut field = state
            .animated_field(session)
            .ok_or_else(|| Unsupported::Stage("observed field unavailable".into()))?;
        if let Some(pin) = options.debug_camp_receipt {
            field = field.with_debug_camp_receipt(pin);
        }
        let viewport = FieldViewport::for_session(session);
        caches
            .field_canvas
            .render_whole_frame(&field, visuals, pack, viewport, has_picture)?;
        caches.field_canvas.composite_onto_frame(frame);
    }
    Ok(())
}

impl CutsceneTarget for Frame {
    fn replace_opaque_rgba(&mut self, rgba: &[u8], label: &'static str) -> Result<(), Unsupported> {
        *self = overlays::frame_from_opaque_rgba(rgba, label)?;
        Ok(())
    }

    fn composite_surface(&mut self, surface: &Surface) {
        for (at, &rgba) in surface.rgba().as_chunks::<4>().0.iter().enumerate() {
            if rgba[3] == 0 {
                continue;
            }
            self.blend_over((at % WIDTH) as i32, (at / WIDTH) as i32, rgba);
        }
    }

    fn blend_full_rgba(&mut self, rgba: [u8; 4]) {
        self.blend_rect(FULL_RECT, rgba);
    }
}
