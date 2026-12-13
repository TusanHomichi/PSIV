//! The field layer: the map's base picture, the field's sprites, and the
//! map's priority overlay over them, drawn from the session and the pack
//! without an engine.
//!
//! The order is the shell's (`psiv-godot`'s field nodes): the base picture,
//! then every field sprite, then the priority overlay, which the shell keeps
//! above all field sprites (the pack's sheets carry no sprite priority bit).
//! Which object draws, with which sheet, frame and position are the shared
//! rules of [`crate::sprites`] and [`crate::animation`].
//!
//! Like the map layer this is a [`Layer`], not a frame: the windows and any
//! sprite the session's field does not own (a camp cursor, say) may sit
//! above it. Its coverage is layered: a pixel the overlay draws is covered
//! whatever sprite lies under it, a sprite pixel is covered where no other
//! sprite reaches it and the base picture lies under it, and the base is
//! covered where no sprite may draw. A sprite whose frame the session does
//! not determine is *withheld* ([`FieldSprite::frame`] is `None`): its whole
//! frame rectangle is uncovered below the overlay rather than drawn as a
//! guess. With the session alone this includes changing sequences, the
//! party outside camp, routine-driven objects and ambiguous talk turns.
//! Across scenes use [`AnimatedField`]. A snapshot has no record of an
//! anchor retained on a node or visibility retained on a scene fault.
//! [`AnimatedField`] adds playback history. It still withholds objects a
//! routine moves under camp, where a walk frame may survive unseen.
//! Sprite-over-sprite order is not modelled: where two drawn sprites'
//! pixels meet, those pixels are uncovered.
//!
//! What the layer cannot place at all it refuses ([`Unsupported`]): the
//! map layer's refusals, a vehicle, a beam or eclipse-torch object, an
//! object a scene rewrote, and a sheet or frame the pack does not have.
//! The shell can keep scene-created objects standing after the scene ends.
//! After a creation or spawn the layer refuses the field until a map change.

use std::collections::BTreeMap;

use psiv_core::palette::PALETTE_WORDS;
use psiv_data::color::IndexLayout;
use psiv_data::{PackOverlay, Sheet};
use psiv_runtime::{Runtime, Session};

use crate::animation::{AnimatedField, FieldAnimation};
use crate::frame::{HEIGHT, Layer, Rect, WIDTH};
use crate::indexed::Indexed;
use crate::map::{MapPictures, field_pictures};
use crate::software::{Unsupported, refuse_unsupported};
use crate::sprites::{
    clock_free_frame, frame_top_left, map_objects, member_sheet, motion_pixel_position,
    npc_pixel_position, sequence_name, sheet_sequences,
};

/// The object a field sprite stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum FieldObject {
    /// Party slot 0.
    Leader,
    /// Party slot 1 onwards.
    Follower(usize),
    /// A map object's slot ([`crate::sprites::MapObject::index`]).
    Object(usize),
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

/// The field sprites `session` shows: the party, leader first, then the
/// current map's objects in slot order.
///
/// # Errors
///
/// The session shows a screen that replaces the field or a scene; or a
/// vehicle, a beam or eclipse-torch object, or an object a scene rewrote; or
/// an object whose sheet the pack does not have.
pub fn field_sprites(session: &Session) -> Result<Vec<FieldSprite>, Unsupported> {
    sprites(session, None)
}

impl AnimatedField<'_> {
    /// Field sprites at this observed tick, including the walk and talk history.
    ///
    /// # Errors
    ///
    /// As [`field_sprites`].
    pub fn field_sprites(&self) -> Result<Vec<FieldSprite>, Unsupported> {
        sprites(self.session, Some(self.animation))
    }

    /// The field layer at this observed tick. Drawing never advances playback.
    ///
    /// # Errors
    ///
    /// As [`field_layer`].
    pub fn field_layer(&self, pack: &PackOverlay) -> Result<Layer, Unsupported> {
        layer(self.session, pack, Some(self.animation))
    }
}

fn sprites(
    session: &Session,
    animation: Option<&FieldAnimation>,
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
    if let Some(what) = object_refusal(runtime) {
        return Err(Unsupported::Sprite(what));
    }
    let camera = runtime.camera().position();
    let place = |object: FieldObject, sheet: &Sheet, anchor: (i32, i32), frame: Option<i32>| {
        let (x, y) = frame_top_left((sheet.origin_x, sheet.origin_y), anchor);
        FieldSprite {
            object,
            sheet: sheet.id.clone(),
            frame,
            rect: Rect::new(
                x - camera.0,
                y - camera.1,
                sheet.frame_width as i32,
                sheet.frame_height as i32,
            ),
        }
    };
    // The pad reaches the field only while no window owns it: the camp's
    // frames carry no field input, so the shell draws the party at rest.
    // Outside the camp the shell's walk flag reads the pad.
    let at_rest = session.camp_view().is_some();
    let mut sprites = Vec::new();
    for (slot, member) in runtime.members().into_iter().enumerate() {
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
        sprites.push(place(object, sheet, anchor, frame));
    }
    let motions = runtime.object_motions();
    for object in map_objects(runtime) {
        let sheet = runtime
            .data()
            .sheet(&object.sheet)
            .ok_or_else(|| Unsupported::Art(format!("sheet {}", object.sheet)))?;
        let motion = motions
            .iter()
            .find(|motion| motion.npc_index == object.index);
        let id = FieldObject::Object(object.index);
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
            // The camp receipt holds a walk frame absent from session history.
            // Never substitute the native debug fixture's pinned frame.
            let frame =
                (!(at_rest && motion.is_some())).then(|| pose.frame(&sheet_sequences(sheet), None));
            place(id, sheet, pose.anchor, frame)
        } else if let Some(motion) = motion {
            let offset = runtime
                .map()
                .npcs()
                .get(object.index)
                .map_or((0, 0), crate::sprites::npc_offset);
            let at = motion_pixel_position(motion.cell, offset, motion.offset_16ths);
            place(id, sheet, at, None)
        } else {
            // Without playback a talk turn and a map rebuild can leave the
            // same live facing but different frames on the node.
            let frame = resting_frame(
                &sheet_sequences(sheet),
                &object.idle,
                runtime.map().npcs().get(object.index).map(|npc| npc.facing),
                runtime.talk_facing(object.index),
            );
            place(id, sheet, object.anchor, frame)
        };
        sprites.push(sprite);
    }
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
fn object_refusal(runtime: &Runtime) -> Option<String> {
    if runtime.scene_created_field_objects() {
        return Some("scene-created field objects".to_owned());
    }
    if runtime.vehicle_draw_state().is_some() {
        return Some("a vehicle".to_owned());
    }
    if runtime.eclipse_torch_objects().next().is_some() {
        return Some("the eclipse torch's objects".to_owned());
    }
    if let Some(actor) = runtime
        .bespoke_actors()
        .iter()
        .find(|actor| actor.beam_draw().is_some())
    {
        return Some(format!("object {}'s beam", actor.npc_index()));
    }
    let record = runtime.map_record()?;
    runtime
        .map()
        .npcs()
        .iter()
        .zip(&record.npcs)
        .position(|(npc, own)| npc.active && npc.id.0 != own.object_id)
        .map(|index| format!("object {index}, which a scene rewrote"))
}

/// The sheets a set of field sprites draws, decoded once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpriteStrips {
    strips: BTreeMap<String, Strip>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Strip {
    picture: Indexed,
    /// The CRAM line its indices draw on, when the record names one.
    line: Option<u8>,
    frame_count: i32,
    /// One frame's width and height.
    frame: (i32, i32),
}

impl SpriteStrips {
    /// Decodes the strips of `sprites`' sheets through `pack`.
    ///
    /// # Errors
    ///
    /// A sheet the pack does not have, a strip that will not decode or is
    /// not indexed, or that is narrower than its frames.
    pub fn load(
        runtime: &Runtime,
        pack: &PackOverlay,
        sprites: &[FieldSprite],
    ) -> Result<SpriteStrips, Unsupported> {
        let mut strips = BTreeMap::new();
        for sprite in sprites {
            if strips.contains_key(&sprite.sheet) {
                continue;
            }
            let sheet = runtime
                .data()
                .sheet(&sprite.sheet)
                .ok_or_else(|| Unsupported::Art(format!("sheet {}", sprite.sheet)))?;
            let picture =
                Indexed::read(pack, &sheet.png).map_err(|error| Unsupported::Art(error.0))?;
            let wide = sheet
                .frame_count
                .checked_mul(sheet.frame_width)
                .and_then(|width| usize::try_from(width).ok());
            let tall = usize::try_from(sheet.frame_height).ok();
            if wide.is_none_or(|wide| wide > picture.width)
                || tall.is_none_or(|tall| tall > picture.height)
            {
                return Err(Unsupported::Art(format!(
                    "{}, narrower than its {} frames",
                    sheet.png, sheet.frame_count
                )));
            }
            let strip = Strip {
                picture,
                line: sheet.cram_line(),
                frame_count: sheet.frame_count as i32,
                frame: (sheet.frame_width as i32, sheet.frame_height as i32),
            };
            strips.insert(sprite.sheet.clone(), strip);
        }
        Ok(SpriteStrips { strips })
    }

    /// The colour of `sprite`'s frame pixel (`dx`, `dy`), `None` where it is
    /// transparent: index `i` on its sheet's CRAM line while `live`
    /// ([`IndexLayout::Line`], colour 0 transparent), else the strip's own
    /// colour.
    fn colour(
        &self,
        sprite: &FieldSprite,
        strip: &Strip,
        (sx, sy): (usize, usize),
        words: &[u16; PALETTE_WORDS],
        live: bool,
    ) -> Result<Option<[u8; 3]>, Unsupported> {
        let picture = &strip.picture;
        let at = sy * picture.width + sx;
        if !picture.opaque[at] {
            return Ok(None);
        }
        let index = picture.index[at];
        if !live {
            return Ok(Some(picture.palette[usize::from(index)]));
        }
        let line = strip.line.ok_or_else(|| {
            Unsupported::Art(format!(
                "sheet {}, which names no CRAM line, on a live palette",
                sprite.sheet
            ))
        })?;
        if index > 15 {
            return Err(Unsupported::Art(format!(
                "sheet {}: index {index}, past its CRAM line",
                sprite.sheet
            )));
        }
        Ok(IndexLayout::Line(line)
            .slot(index)
            .map(|slot| psiv_data::color::cram_rgb(words[slot])))
    }

    /// Draws `sprite`'s opaque pixels into `layer` over whatever is there.
    /// A withheld sprite draws nothing.
    ///
    /// # Errors
    ///
    /// Its sheet is not one of these, its frame is not the sheet's, or its
    /// art draws a colour past its CRAM line or on no line at all while the
    /// palette is live.
    pub fn draw(
        &self,
        layer: &mut Layer,
        sprite: &FieldSprite,
        words: &[u16; PALETTE_WORDS],
        live: bool,
    ) -> Result<(), Unsupported> {
        self.each_pixel(sprite, words, live, |x, y, colour| layer.put(x, y, colour))
    }

    /// Calls `put` with every opaque on-screen pixel of `sprite`.
    fn each_pixel(
        &self,
        sprite: &FieldSprite,
        words: &[u16; PALETTE_WORDS],
        live: bool,
        mut put: impl FnMut(i32, i32, [u8; 3]),
    ) -> Result<(), Unsupported> {
        let Some(frame) = sprite.frame else {
            return Ok(());
        };
        let strip = self
            .strips
            .get(&sprite.sheet)
            .ok_or_else(|| Unsupported::Art(format!("sheet {}, not loaded", sprite.sheet)))?;
        let (width, height) = strip.frame;
        if !(0..strip.frame_count).contains(&frame)
            || (sprite.rect.width, sprite.rect.height) != (width, height)
        {
            return Err(Unsupported::Art(format!(
                "frame {frame} of sheet {} at {}",
                sprite.sheet, sprite.rect
            )));
        }
        for dy in 0..height {
            for dx in 0..width {
                let (x, y) = (sprite.rect.x + dx, sprite.rect.y + dy);
                if !on_screen(x, y) {
                    continue;
                }
                // Inside the strip: `load` checked its frames fit.
                let source = ((frame * width + dx) as usize, dy as usize);
                if let Some(colour) = self.colour(sprite, strip, source, words, live)? {
                    put(x, y, colour);
                }
            }
        }
        Ok(())
    }
}

fn on_screen(x: i32, y: i32) -> bool {
    (0..WIDTH as i32).contains(&x) && (0..HEIGHT as i32).contains(&y)
}

/// The field layer: `pictures`' base at `camera`, `sprites` over it, the
/// priority overlay over them, all in `words` while `live`.
///
/// A sprite pixel draws only where the base picture lies under it: past the
/// picture's edge the planes are not known, and a priority tile there could
/// hide it. Where two drawn sprites' pixels meet, and over every withheld
/// sprite's rectangle, the layer is uncovered until the overlay draws.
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
    let mut layer = Layer::new();
    pictures.draw_base(&mut layer, camera, words);
    let mut drawn_by = vec![0_u8; WIDTH * HEIGHT];
    for sprite in sprites {
        strips.each_pixel(sprite, words, live, |x, y, colour| {
            if pictures.shows(camera, x, y) {
                let at = y as usize * WIDTH + x as usize;
                drawn_by[at] = drawn_by[at].saturating_add(1);
                layer.put(x, y, colour);
            }
        })?;
    }
    for (at, &count) in drawn_by.iter().enumerate() {
        if count > 1 {
            layer.uncover((at % WIDTH) as i32, (at / WIDTH) as i32);
        }
    }
    for sprite in sprites.iter().filter(|sprite| sprite.frame.is_none()) {
        let rect = sprite.rect;
        for y in rect.y..rect.y + rect.height {
            for x in rect.x..rect.x + rect.width {
                layer.uncover(x, y);
            }
        }
    }
    pictures.draw_over(&mut layer, camera, words);
    Ok(layer)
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
    layer(session, pack, None)
}

fn layer(
    session: &Session,
    pack: &PackOverlay,
    animation: Option<&FieldAnimation>,
) -> Result<Layer, Unsupported> {
    let pictures = field_pictures(session, pack)?;
    let sprites = sprites(session, animation)?;
    let runtime = session.runtime();
    let strips = SpriteStrips::load(runtime, pack, &sprites)?;
    let cram = runtime.cram();
    compose(
        &pictures,
        runtime.camera().position(),
        &cram.words,
        cram.live,
        &sprites,
        &strips,
    )
}

#[cfg(test)]
mod tests;
