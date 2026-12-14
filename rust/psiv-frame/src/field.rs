//! The field layer: the map's base picture, the field's sprites, and the
//! map's priority overlay over them, drawn from the session and the pack
//! without an engine.
//!
//! The order is the shell's (`psiv-godot`'s field nodes): the base picture,
//! then every field sprite, then the priority overlay, which the shell keeps
//! above all field sprites (the pack's sheets carry no sprite priority bit).
//! Which object draws, with which sheet, frame and position are the shared
//! rules of [`crate::sprites`], [`crate::animation`] and [`actors`].
//!
//! Like the map layer this is a [`Layer`], not a frame: the windows and any
//! sprite the session's field does not own (a camp cursor, say) may sit
//! above it. Its coverage is layered: a pixel the overlay draws is covered
//! whatever sprite lies under it, a drawn opaque sprite pixel is covered
//! where the base picture lies under it and either no other sprite reaches it
//! or [`compare_sprites`] proves one sprite strictly in front, and the base is
//! covered where no sprite may draw. A sprite whose frame the session does
//! not determine is *withheld* ([`FieldSprite::frame`] is `None`): its whole
//! frame rectangle is uncovered below the overlay rather than drawn as a
//! guess. With the session alone this includes changing sequences, the
//! party outside camp, routine-driven objects and ambiguous talk turns.
//! Across scenes use [`AnimatedField`]. A snapshot has no record of an
//! anchor retained on a node, visibility retained on a scene fault, or
//! creation/rebuild tie order between party/follower and map-object nodes.
//! [`AnimatedField`] adds playback and tree-order history. It still withholds
//! objects a routine moves under camp, where a walk frame may survive unseen.
//! Ordinary sprite-over-sprite order models `psiv-godot`'s `Field` node tree
//! (`y_sort_enabled = true`, `$124` moving platforms at `z_index = 4`, all
//! other field sprites at `z_index = 5`, feet-Y origin `rect.y + rect.height`,
//! and child-list tie order) rather than cartridge VDP sprite priority; where
//! relative order cannot be proven (including equal-feet-Y ties within the same
//! `z_index` tier involving dynamically allocated `temporary_nodes` whose
//! reuse history was not recorded), overlapping opaque pixels stay uncovered.
//!
//! What the layer cannot place at all it refuses ([`Unsupported`]): the
//! map layer's refusals, sprites on a wrapping map smaller than the screen,
//! a sprite whose period-shifted alias intersects the screen outside
//! `Camera::sprite_pos`'s seam test (`loc_4509C`, `docs/field/CAMERA.md`), a
//! sheet or frame the pack does not have (including a mounted vehicle whose
//! sheet is absent), and without observed scene visuals and temporary sheets
//! (`AnimatedField::field_layer_with_scene`), an eclipse-torch object, an
//! object a scene rewrote, or scene-created field objects. Bespoke barrier
//! beams draw directly from their runtime-owned mapping and visibility
//! ([`actors`]). While a vehicle is mounted, it replaces the party leader and
//! followers while leaving map objects visible; the runtime records consecutive
//! movement ticks, so snapshots and [`AnimatedField`] resolve the same vehicle
//! frame. On wrapping maps, `psiv-godot`'s `field_visuals.rs` currently places
//! sprite nodes in unwrapped map coordinates, so native captures only match
//! this layer while no sprite requires seam wrapping. With observed scene
//! visuals and packed temporary sheets, [`temporary`] shares ordinary
//! scene-created temporary-actor placement, playback, `$124` moving-platform
//! layer, absence and lifetime decisions with the shell while continuing to
//! refuse active, faulted, unobserved or out-of-sync scene state.

pub mod actors;
mod canvas;
mod order;
mod strips;
pub mod temporary;

use std::cmp::Ordering;
use std::collections::BTreeSet;

use psiv_core::palette::PALETTE_WORDS;
use psiv_core::{Camera, CameraBounds, CameraEdges};
use psiv_data::{PackOverlay, Sheet};
use psiv_runtime::{Runtime, Session};

use self::actors::{
    TemporarySheets, beam_frame, beam_pose, place_eclipse_torch, place_rewritten_npcs,
};
pub use self::canvas::{FieldCanvas, FieldCanvasStats, FieldRender, FieldViewport};
pub use self::order::{FieldSpriteOrder, compare_sprites, feet_y, z_index};
pub use self::strips::SpriteStrips;
#[cfg(test)]
use self::strips::Strip;
use self::temporary::{place_temporary_objects, temporary_history_refusal};
use crate::animation::{AnimatedField, DebugCampReceiptPin, FieldAnimation};
use crate::frame::{FieldTarget, HEIGHT, Layer, Rect, WIDTH};
use crate::map::{MapPictures, camera_refusal, field_pictures, picture_shows_in};
use crate::scene::SceneVisuals;
use crate::software::{Unsupported, refuse_unsupported};
use crate::sprites::{
    FieldSpriteVisibility, clock_free_frame, field_vehicle, map_objects, member_sheet,
    motion_pixel_position, npc_pixel_position, screen_frame_top_left, sequence_name,
    sheet_sequences,
};

/// The object a field sprite stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum FieldObject {
    /// Party slot 0.
    Leader,
    /// Party slot 1 onwards.
    Follower(usize),
    /// The mounted field vehicle replacing the party.
    Vehicle,
    /// A map object's slot ([`crate::sprites::MapObject::index`]).
    Object(usize),
    /// A map object rewritten by a scene to draw on a dynamic temporary node.
    RewrittenObject(usize),
    /// A `$338` Eclipse Torch flame's secondary object slot (`0..9`).
    EclipseTorch(usize),
    /// A scene-created temporary object's slot on the shared actor plane (`z_index = 5`).
    Temporary(usize),
    /// A `$124` moving-platform temporary object's slot below ordinary actors (`z_index = 4`).
    TemporaryPlatform(usize),
}

/// One field sprite as the shell draws it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldSprite {
    pub object: FieldObject,
    /// Its sheet's id.
    pub sheet: String,
    /// The strip frame it shows, or `None` when the session does not
    /// determine it: then it is withheld, and its rectangle uncovered.
    pub frame: Option<i32>,
    /// Its frame's rectangle on screen.
    pub rect: Rect,
}

/// The field sprites `session` shows: the party (leader first) or the mounted
/// vehicle in their place, then the current map's objects in slot order
/// (including visible barrier beams; hidden beams are omitted).
///
/// # Errors
///
/// The session shows a screen that replaces the field or a scene; or an
/// eclipse-torch object, or an object a scene rewrote (which need observed
/// scene visuals); or an object or mounted vehicle whose sheet or beam
/// mapping the pack does not have.
pub fn field_sprites(session: &Session) -> Result<Vec<FieldSprite>, Unsupported> {
    sprites(session, None, None, None)
}

#[derive(Clone, Copy)]
pub(super) struct SceneContext<'a> {
    pub(super) visuals: &'a SceneVisuals,
    pub(super) sheets: &'a TemporarySheets,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct SpriteViewport {
    pub(crate) origin: (i32, i32),
    pub(crate) width: usize,
    pub(crate) height: usize,
}

impl SpriteViewport {
    pub(crate) const fn native(origin: (i32, i32)) -> Self {
        Self {
            origin,
            width: WIDTH,
            height: HEIGHT,
        }
    }
}

pub(crate) fn viewport_rect(
    object: FieldObject,
    camera: &Camera,
    viewport: SpriteViewport,
    origin: (i32, i32),
    anchor: (i32, i32),
    size: (i32, i32),
) -> Result<Rect, Unsupported> {
    let bounds = camera.bounds_on(camera.active_plane());
    if bounds.edges == CameraEdges::Wrapping
        && viewport != SpriteViewport::native(camera.position())
    {
        return wrapping_viewport_rect(object, bounds, viewport, origin, anchor, size);
    }
    let (sx, sy) = screen_frame_top_left(camera, origin, anchor);
    let (cam_x, cam_y) = camera.position();
    let x = i32::try_from(i64::from(sx) + i64::from(cam_x) - i64::from(viewport.origin.0))
        .map_err(|_| Unsupported::Sprite(format!("{object:?} leaves viewport coordinate range")))?;
    let y = i32::try_from(i64::from(sy) + i64::from(cam_y) - i64::from(viewport.origin.1))
        .map_err(|_| Unsupported::Sprite(format!("{object:?} leaves viewport coordinate range")))?;
    let rect = Rect::new(x, y, size.0, size.1);
    if wrapping_sprite_aliases_on_viewport(rect, bounds, (viewport.width, viewport.height)) {
        return Err(Unsupported::Sprite(format!(
            "{object:?} straddling the wrapping seam outside the camera's seam test"
        )));
    }
    Ok(rect)
}

/// Toroidal sprite placement for a non-native viewport (e.g. widescreen or
/// smooth-camera guard) on a wrapping map: picks the unique periodic copy that
/// intersects `viewport`, places offscreen sprites canonically outside
/// `viewport`, and refuses true aliasing when two or more periodic copies
/// intersect `viewport` simultaneously.
fn wrapping_viewport_rect(
    object: FieldObject,
    bounds: CameraBounds,
    viewport: SpriteViewport,
    origin: (i32, i32),
    anchor: (i32, i32),
    size: (i32, i32),
) -> Result<Rect, Unsupported> {
    let (w, h) = (i64::from(bounds.width), i64::from(bounds.height));
    if w <= 0 || h <= 0 {
        return Err(Unsupported::Sprite(format!(
            "{object:?} on a wrapping map with empty extent"
        )));
    }
    let base_x = i64::from(anchor.0) - i64::from(origin.0) - i64::from(viewport.origin.0);
    let base_y = i64::from(anchor.1) - i64::from(origin.1) - i64::from(viewport.origin.1);
    let x_shifts = wrapping_axis_shifts(base_x, size.0, viewport.width, w);
    let y_shifts = wrapping_axis_shifts(base_y, size.1, viewport.height, h);
    if let (Some((kx_lo, kx_hi)), Some((ky_lo, ky_hi))) = (x_shifts, y_shifts)
        && kx_lo <= kx_hi
        && ky_lo <= ky_hi
        && (kx_lo < kx_hi || ky_lo < ky_hi)
    {
        return Err(Unsupported::Sprite(format!(
            "{object:?} aliases across the wrapping seam on viewport {}x{}",
            viewport.width, viewport.height
        )));
    }
    let place_axis =
        |base: i64, shifts: Option<(i64, i64)>, period: i64| -> Result<i32, Unsupported> {
            let coord = match shifts {
                Some((lo, _)) => base + lo * period,
                None => base.rem_euclid(period),
            };
            i32::try_from(coord).map_err(|_| {
                Unsupported::Sprite(format!("{object:?} leaves viewport coordinate range"))
            })
        };
    let x = place_axis(base_x, x_shifts, w)?;
    let y = place_axis(base_y, y_shifts, h)?;
    Ok(Rect::new(x, y, size.0, size.1))
}

impl AnimatedField<'_> {
    /// Field sprites at this observed tick, including the walk and talk history.
    ///
    /// # Errors
    ///
    /// As [`field_sprites`].
    pub fn field_sprites(&self) -> Result<Vec<FieldSprite>, Unsupported> {
        sprites(
            self.session,
            Some(self.animation),
            self.debug_camp_receipt,
            None,
        )
    }

    /// Field sprites at this observed tick with accumulated scene visuals and
    /// packed temporary sheets (`presentation/panels.json`), placing observed
    /// scene-created temporary objects, rewritten map NPCs and `$338` Eclipse
    /// Torch flames alongside map objects.
    ///
    /// # Errors
    ///
    /// Refuses active or faulted scenes, retained character visibility hides,
    /// unobserved or out-of-sync scene-created field-object history, missing
    /// sheets, unloaded art, unanchored active temporary objects, missing
    /// authored playback sequences, unobserved rewritten playback history,
    /// unrenderable beam/torch mappings, or wrapping seam refusals.
    pub fn field_sprites_with_scene(
        &self,
        scene: &SceneVisuals,
        sheets: &TemporarySheets,
    ) -> Result<Vec<FieldSprite>, Unsupported> {
        sprites(
            self.session,
            Some(self.animation),
            self.debug_camp_receipt,
            Some(SceneContext {
                visuals: scene,
                sheets,
            }),
        )
    }

    /// The field layer at this observed tick. Drawing never advances playback.
    ///
    /// # Errors
    ///
    /// As [`field_layer`].
    pub fn field_layer(&self, pack: &PackOverlay) -> Result<Layer, Unsupported> {
        layer(
            self.session,
            pack,
            Some(self.animation),
            self.debug_camp_receipt,
            None,
        )
    }

    /// The field layer at this observed tick with accumulated scene visuals and
    /// packed temporary sheets loaded from `pack`. Drawing never advances
    /// playback or mutates `scene`.
    ///
    /// # Errors
    ///
    /// As [`Self::field_sprites_with_scene`], plus map-layer or art refusals.
    pub fn field_layer_with_scene(
        &self,
        scene: &SceneVisuals,
        pack: &PackOverlay,
    ) -> Result<Layer, Unsupported> {
        layer(
            self.session,
            pack,
            Some(self.animation),
            self.debug_camp_receipt,
            Some(scene),
        )
    }
}

fn sprites(
    session: &Session,
    animation: Option<&FieldAnimation>,
    debug_camp_receipt: Option<DebugCampReceiptPin>,
    scene: Option<SceneContext<'_>>,
) -> Result<Vec<FieldSprite>, Unsupported> {
    sprites_in_viewport(session, animation, debug_camp_receipt, scene, None)
}

pub(super) fn sprites_in_viewport(
    session: &Session,
    animation: Option<&FieldAnimation>,
    debug_camp_receipt: Option<DebugCampReceiptPin>,
    scene: Option<SceneContext<'_>>,
    viewport: Option<SpriteViewport>,
) -> Result<Vec<FieldSprite>, Unsupported> {
    refuse_unsupported(session, true)?;
    let runtime = session.runtime();
    if runtime.scene_active() {
        return Err(Unsupported::Overlay(
            "a scene, whose actors the shell places",
        ));
    }
    if animation.is_some_and(|history| history.faulted) {
        return Err(Unsupported::Overlay(
            "a faulted scene with retained visibility",
        ));
    }
    if let Some(ctx) = scene
        && runtime
            .game()
            .party_members()
            .into_iter()
            .any(|id| !ctx.visuals.character_visible(id.0))
    {
        return Err(Unsupported::Overlay(
            "a retained scene character visibility hide",
        ));
    }
    if let Some(what) = object_refusal(runtime, animation, scene.map(|ctx| ctx.visuals)) {
        return Err(Unsupported::Sprite(what));
    }
    let camera = runtime.camera();
    if let Some(what) = camera_refusal(camera) {
        return Err(Unsupported::Effect(what));
    }
    let viewport = viewport.unwrap_or_else(|| SpriteViewport::native(camera.position()));
    let bounds = camera.bounds_on(camera.active_plane());
    let min_w = viewport.width.max(WIDTH) as i32;
    let min_h = viewport.height.max(HEIGHT) as i32;
    if bounds.edges == CameraEdges::Wrapping && (bounds.width < min_w || bounds.height < min_h) {
        let what = if viewport.width == WIDTH && viewport.height == HEIGHT {
            "sprites on a wrapping map smaller than the screen"
        } else {
            "sprites on a wrapping map smaller than the viewport"
        };
        return Err(Unsupported::Sprite(what.to_owned()));
    }
    let mut custom_slots = BTreeSet::new();
    let mut custom_sprites = Vec::new();
    if let Some(ctx) = scene {
        if let Some(animation) = animation {
            custom_sprites.extend(place_temporary_objects(
                runtime,
                animation,
                ctx.visuals,
                ctx.sheets,
                camera,
                viewport,
                &mut custom_slots,
            )?);
        }
        custom_sprites.extend(place_rewritten_npcs(
            runtime,
            ctx.visuals,
            ctx.sheets,
            animation.map(FieldAnimation::tick),
            camera,
            viewport,
            &mut custom_slots,
        )?);
        custom_sprites.extend(place_eclipse_torch(
            runtime.eclipse_torch_objects(),
            ctx.visuals,
            ctx.sheets,
            camera,
            viewport,
            &mut custom_slots,
        )?);
    }
    let place = |object: FieldObject,
                 sheet: &Sheet,
                 anchor: (i32, i32),
                 frame: Option<i32>|
     -> Result<FieldSprite, Unsupported> {
        let rect = viewport_rect(
            object,
            camera,
            viewport,
            (sheet.origin_x, sheet.origin_y),
            anchor,
            (sheet.frame_width as i32, sheet.frame_height as i32),
        )?;
        Ok(FieldSprite {
            object,
            sheet: sheet.id.clone(),
            frame,
            rect,
        })
    };
    // The pad reaches the field only while no window owns it: the camp's
    // frames carry no field input, so the shell draws the party at rest.
    // Outside the camp the shell's walk flag reads the pad.
    let at_rest = session.camp_view().is_some();
    let visibility = FieldSpriteVisibility::resolve(runtime, None);
    let mut sprites = Vec::new();
    if visibility.vehicle
        && let Some(vehicle) = field_vehicle(runtime)
    {
        let sheet = vehicle
            .sheet
            .ok_or_else(|| Unsupported::Art(format!("vehicle {}'s sheet", vehicle.index)))?;
        let frame = vehicle.frame(&sheet_sequences(sheet));
        sprites.push(place(
            FieldObject::Vehicle,
            sheet,
            vehicle.anchor,
            Some(frame),
        )?);
    }
    for (slot, member) in runtime.members().into_iter().enumerate() {
        if !visibility.party.get(slot).copied().unwrap_or(false) {
            continue;
        }
        let object = if slot == 0 {
            FieldObject::Leader
        } else {
            FieldObject::Follower(slot)
        };
        let sheet = member_sheet(runtime, slot)
            .ok_or_else(|| Unsupported::Art(format!("party slot {slot}'s sheet")))?;
        let (anchor, frame) = if let Some(animation) = animation {
            let pose = &animation.members()[slot];
            (pose.anchor, Some(pose.frame(&sheet_sequences(sheet))))
        } else {
            let frame = at_rest
                .then(|| {
                    clock_free_frame(&sheet_sequences(sheet), sequence_name(false, member.facing))
                })
                .flatten();
            (
                npc_pixel_position(member.cell, member.render_offset_16ths),
                frame,
            )
        };
        sprites.push(place(object, sheet, anchor, frame)?);
    }
    let objects = map_objects(runtime);
    for actor in runtime
        .bespoke_actors()
        .iter()
        .filter(|actor| actor.beam_draw().is_some())
    {
        let slot = actor.npc_index();
        if !runtime.map().npcs().get(slot).is_some_and(|npc| npc.active)
            || custom_slots.contains(&slot)
        {
            continue;
        }
        if let Some(Err(why)) = beam_pose(runtime, slot) {
            return Err(Unsupported::Sprite(format!("object {slot}'s beam: {why}")));
        }
        if !objects.iter().any(|object| object.index == slot) {
            return Err(Unsupported::Art(format!(
                "object {slot}'s beam has no sprite"
            )));
        }
    }
    let motions = runtime.object_motions();
    for object in objects {
        if custom_slots.contains(&object.index) {
            continue;
        }
        let sheet = runtime
            .data()
            .sheet(&object.sheet)
            .ok_or_else(|| Unsupported::Art(format!("sheet {}", object.sheet)))?;
        let id = FieldObject::Object(object.index);
        if let Some(beam) = beam_pose(runtime, object.index) {
            let beam = beam.map_err(|why| {
                Unsupported::Sprite(format!("object {}'s beam: {why}", object.index))
            })?;
            let anchor = if let Some(animation) = animation {
                let pose = animation
                    .npc(object.index)
                    .filter(|pose| pose.object.sheet == object.sheet && pose.beam() == Some(beam))
                    .ok_or_else(|| {
                        Unsupported::Sprite(format!(
                            "object {}'s beam without matching playback",
                            object.index
                        ))
                    })?;
                pose.anchor
            } else {
                object.anchor
            };
            if beam.visible {
                let frame = beam_frame(&sheet_sequences(sheet), beam.mapping).ok_or_else(|| {
                    Unsupported::Art(format!(
                        "beam mapping {} of sheet {}",
                        beam.mapping, object.sheet
                    ))
                })?;
                sprites.push(place(id, sheet, anchor, Some(frame))?);
            }
            continue;
        }
        let motion = motions
            .iter()
            .find(|motion| motion.npc_index == object.index);
        let sprite = if let Some(animation) = animation {
            let pose = animation
                .npc(object.index)
                .filter(|pose| pose.object.sheet == object.sheet)
                .ok_or_else(|| {
                    Unsupported::Sprite(format!(
                        "object {} without matching playback",
                        object.index
                    ))
                })?;
            // Ordinary gameplay withholds a routine-moved object under camp
            // because the runtime keeps no frozen walk phase. Only an explicit
            // fixture-only pin resolves tape 22's suspended wanderer in camp.
            let frame = if at_rest && motion.is_some() {
                debug_camp_receipt
                    .and_then(|pin| {
                        pin.frame(
                            runtime.map_id().0,
                            at_rest,
                            runtime.field_suspended(),
                            object.index,
                            &object.sheet,
                        )
                    })
                    .map(|pinned| pose.frame(&sheet_sequences(sheet), Some(pinned)))
            } else {
                Some(pose.frame(&sheet_sequences(sheet), None))
            };
            place(id, sheet, pose.anchor, frame)?
        } else if let Some(motion) = motion {
            let offset = runtime
                .map()
                .npcs()
                .get(object.index)
                .map_or((0, 0), crate::sprites::npc_offset);
            let at = motion_pixel_position(motion.cell, offset, motion.offset_16ths);
            place(id, sheet, at, None)?
        } else {
            // Without playback a talk turn and a map rebuild can leave the
            // same live facing but different frames on the node.
            let frame = resting_frame(
                &sheet_sequences(sheet),
                &object.idle,
                runtime.map().npcs().get(object.index).map(|npc| npc.facing),
                runtime.talk_facing(object.index),
            );
            place(id, sheet, object.anchor, frame)?
        };
        sprites.push(sprite);
    }
    sprites.extend(custom_sprites);
    Ok(sprites)
}

fn resting_frame(
    sequences: &crate::sprites::SpriteSequences,
    idle: &str,
    live: Option<psiv_core::Direction>,
    talk: Option<psiv_core::Direction>,
) -> Option<i32> {
    let frame = clock_free_frame(sequences, idle)?;
    live.into_iter()
        .chain(talk)
        .all(|facing| clock_free_frame(sequences, sequence_name(false, facing)) == Some(frame))
        .then_some(frame)
}

/// What on the field this layer cannot place, if anything.
fn object_refusal(
    runtime: &Runtime,
    animation: Option<&FieldAnimation>,
    visuals: Option<&SceneVisuals>,
) -> Option<String> {
    if let Some(what) =
        temporary_history_refusal(runtime.scene_created_field_objects(), animation, visuals)
    {
        return Some(what);
    }
    if visuals.is_none() {
        if runtime.eclipse_torch_objects().next().is_some() {
            return Some("the eclipse torch's objects".to_owned());
        }
        let record = runtime.map_record()?;
        return runtime
            .map()
            .npcs()
            .iter()
            .zip(&record.npcs)
            .position(|(npc, own)| npc.active && npc.id.0 != own.object_id)
            .map(|index| format!("object {index}, which a scene rewrote"));
    }
    None
}

#[derive(Clone, Copy)]
pub(super) enum SpritePixel {
    Empty,
    Known(usize),
    Ambiguous,
}

/// Whether a sprite placed at screen `rect` on a wrapping camera has a
/// period-shifted alias intersecting the 320x224 screen.
#[cfg(test)]
pub(crate) fn wrapping_sprite_aliases_on_screen(rect: Rect, bounds: CameraBounds) -> bool {
    wrapping_sprite_aliases_on_viewport(rect, bounds, (WIDTH, HEIGHT))
}

/// Inclusive range `(k_lo, k_hi)` of periodic shifts `k` such that
/// `[base + k * period, base + k * period + size)` intersects `[0, limit)`.
/// Returns `None` when `size <= 0` or `limit == 0`, and `Some((lo, hi))` with
/// `lo > hi` when no periodic copy intersects `[0, limit)`.
fn wrapping_axis_shifts(base: i64, size: i32, limit: usize, period: i64) -> Option<(i64, i64)> {
    if size <= 0 || limit == 0 {
        return None;
    }
    let size = i64::from(size);
    let limit = limit as i64;
    let lo = -((base + size - 1).div_euclid(period));
    let hi = (limit - 1 - base).div_euclid(period);
    Some((lo, hi))
}

/// Whether a sprite placed at viewport `rect` on a wrapping camera has a
/// nonzero period-shifted alias intersecting `viewport` (`width`, `height`).
///
/// `Camera::sprite_pos` (`loc_4509C`, `ps4.asm:89860`, `docs/field/CAMERA.md`)
/// shifts only when `obj < camera / 2`, so an object standing just behind a
/// near-zero camera across the seam (or on a small torus or widened viewport)
/// can leave wrapped pixels visible at `rect ± k * period` that one
/// [`FieldSprite`] does not cover.
pub(crate) fn wrapping_sprite_aliases_on_viewport(
    rect: Rect,
    bounds: CameraBounds,
    viewport: (usize, usize),
) -> bool {
    if bounds.edges != CameraEdges::Wrapping {
        return false;
    }
    let (w, h) = (i64::from(bounds.width), i64::from(bounds.height));
    if w <= 0 || h <= 0 {
        return true;
    }
    let Some((kx_lo, kx_hi)) = wrapping_axis_shifts(i64::from(rect.x), rect.width, viewport.0, w)
    else {
        return false;
    };
    if kx_lo > kx_hi {
        return false;
    }
    let Some((ky_lo, ky_hi)) = wrapping_axis_shifts(i64::from(rect.y), rect.height, viewport.1, h)
    else {
        return false;
    };
    if ky_lo > ky_hi {
        return false;
    }
    !(kx_lo == 0 && kx_hi == 0 && ky_lo == 0 && ky_hi == 0)
}

/// The field layer: `pictures`' base at `camera`, `sprites` over it, the
/// priority overlay over them, all in `words` while `live`, without observed
/// tree-order history.
///
/// Equivalent to [`compose_ordered`] with `order = None`: overlapping opaque
/// sprites resolve where feet-Y or history-invariant `Field` child order
/// proves a unique front sprite; ambiguous ties, past-edge pixels and withheld
/// rectangles stay uncovered below the priority overlay.
///
/// # Errors
///
/// As [`SpriteStrips::draw`].
pub fn compose(
    pictures: &MapPictures,
    camera: (i32, i32),
    words: &[u16; PALETTE_WORDS],
    live: bool,
    sprites: &[FieldSprite],
    strips: &SpriteStrips,
) -> Result<Layer, Unsupported> {
    compose_ordered(pictures, camera, words, live, sprites, strips, None)
}

/// The field layer with optional observed [`FieldSpriteOrder`] history from
/// [`FieldAnimation::sprite_order`].
///
/// A sprite pixel draws only where the base picture lies under it: past the
/// picture's edge the planes are not known, and a priority tile there could
/// hide it. Where drawn opaque sprites overlap, the unique sprite proven front
/// by [`compare_sprites`] draws; where ordering cannot be proven, or over any
/// withheld sprite's rectangle, the layer stays uncovered until the priority
/// overlay draws.
///
/// # Errors
///
/// As [`SpriteStrips::draw`].
pub fn compose_ordered(
    pictures: &MapPictures,
    camera: (i32, i32),
    words: &[u16; PALETTE_WORDS],
    live: bool,
    sprites: &[FieldSprite],
    strips: &SpriteStrips,
    order: Option<&FieldSpriteOrder>,
) -> Result<Layer, Unsupported> {
    let mut layer = Layer::new();
    pictures.draw_base(&mut layer, camera, words);
    let mut drawn = Vec::new();
    let pass = SpritePass {
        base_size: (pictures.base().width(), pictures.base().height()),
        origin: camera,
        edges: pictures.edges(),
        words,
        live,
        sprites,
        strips,
        order,
    };
    compose_sprites_into(&mut layer, &pass, &mut drawn)?;
    pictures.draw_over(&mut layer, camera, words);
    Ok(layer)
}

pub(super) struct SpritePass<'a> {
    pub(super) base_size: (usize, usize),
    pub(super) origin: (i32, i32),
    pub(super) edges: CameraEdges,
    pub(super) words: &'a [u16; PALETTE_WORDS],
    pub(super) live: bool,
    pub(super) sprites: &'a [FieldSprite],
    pub(super) strips: &'a SpriteStrips,
    pub(super) order: Option<&'a FieldSpriteOrder>,
}

/// Shared sprite composition pass for both 320x224 [`Layer`] draws and
/// variable-viewport [`FieldCanvas`] renders. `target` must already hold the
/// base picture and conveyor-belt tiles for `(pass.origin, target.width(), target.height())`.
pub(super) fn compose_sprites_into<T: FieldTarget>(
    target: &mut T,
    pass: &SpritePass<'_>,
    drawn: &mut Vec<SpritePixel>,
) -> Result<(), Unsupported> {
    let (vw, vh) = (target.width(), target.height());
    drawn.clear();
    drawn.resize(vw * vh, SpritePixel::Empty);
    for index in order::front_to_back_drawn(pass.sprites, pass.order) {
        let sprite = &pass.sprites[index];
        pass.strips
            .each_pixel_in(sprite, pass.words, pass.live, (vw, vh), |x, y, colour| {
                if !picture_shows_in(
                    pass.base_size.0,
                    pass.base_size.1,
                    pass.origin,
                    (vw, vh),
                    pass.edges,
                    x,
                    y,
                ) {
                    return;
                }
                let at = y as usize * vw + x as usize;
                match drawn[at] {
                    SpritePixel::Empty => {
                        drawn[at] = SpritePixel::Known(index);
                        target.put_rgb(x, y, colour);
                    }
                    SpritePixel::Known(front) => {
                        if compare_sprites(&pass.sprites[front], sprite, pass.order)
                            != Some(Ordering::Greater)
                        {
                            drawn[at] = SpritePixel::Ambiguous;
                            target.uncover(x, y);
                        }
                    }
                    SpritePixel::Ambiguous => {}
                }
            })?;
    }
    let (vp_w, vp_h) = (vw as i32, vh as i32);
    for sprite in pass.sprites.iter().filter(|sprite| sprite.frame.is_none()) {
        let rect = sprite.rect;
        let x0 = rect.x.max(0);
        let y0 = rect.y.max(0);
        let x1 = rect.x.saturating_add(rect.width).min(vp_w);
        let y1 = rect.y.saturating_add(rect.height).min(vp_h);
        for y in y0..y1 {
            for x in x0..x1 {
                target.uncover(x, y);
            }
        }
    }
    Ok(())
}

/// The field layer `session` shows: the map at the runtime's camera with
/// the field's sprites between its base and its priority overlay, in the
/// runtime's CRAM.
///
/// # Errors
///
/// Anything [`crate::map::map_layer`] or [`field_sprites`] refuses, or art
/// [`SpriteStrips`] cannot draw.
pub fn field_layer(session: &Session, pack: &PackOverlay) -> Result<Layer, Unsupported> {
    layer(session, pack, None, None, None)
}

fn layer(
    session: &Session,
    pack: &PackOverlay,
    animation: Option<&FieldAnimation>,
    debug_camp_receipt: Option<DebugCampReceiptPin>,
    scene_visuals: Option<&SceneVisuals>,
) -> Result<Layer, Unsupported> {
    let pictures = field_pictures(session, pack)?;
    let loaded = match scene_visuals {
        Some(_) => TemporarySheets::load(pack)?,
        None => TemporarySheets::default(),
    };
    let scene = scene_visuals.map(|visuals| SceneContext {
        visuals,
        sheets: &loaded,
    });
    let sprites = sprites(session, animation, debug_camp_receipt, scene)?;
    let runtime = session.runtime();
    let strips = SpriteStrips::load_with_temporary(runtime, pack, &sprites, &loaded)?;
    let cram = runtime.cram();
    compose_ordered(
        &pictures,
        runtime.camera().position(),
        &cram.words,
        cram.live,
        &sprites,
        &strips,
        animation.map(FieldAnimation::sprite_order),
    )
}

#[cfg(test)]
mod order_tests;
#[cfg(test)]
mod tests;
