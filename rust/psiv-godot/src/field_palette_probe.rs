//! Narrowly typed debug probe over [`FieldCanvas::inspect_sprite`] for the
//! native field palette drivers (`native_vehicle_palette.gd` and
//! `native_temporary_palette.gd`).
//!
//! Gated behind `PSIV_DEBUG_ROUTE=1`, read-only, and backed directly by the
//! same [`FieldCanvas`] the game uploaded to the viewport.

use godot::classes::Image;
use godot::classes::image::Format;
use godot::prelude::*;

use psiv_frame::Rect;
use psiv_frame::field::{FieldCanvas, FieldSpriteLookup, FieldSpriteSelector, FieldSpriteSnapshot};

use crate::Field;
use crate::debug_config::{self, DebugVar};

#[godot_api(secondary)]
impl Field {
    /// Read-only evaluation probe (`PSIV_DEBUG_ROUTE=1`): inspects the placed
    /// vehicle (`kind = "vehicle"`, `object_id = -1`) or scene temporary object
    /// (`kind = "temporary"`, `object_id = 0..=0xFFFF`) from the live
    /// [`FieldCanvas`]. Returns an empty dictionary when disabled or refused.
    #[func]
    fn debug_field_palette_sprite(&self, kind: GString, object_id: i32) -> VarDictionary {
        let kind = kind.to_string();
        probe_canvas_sprite(self.field_plane.canvas(), &kind, object_id)
    }
}

/// Parses the narrowly typed GDExtension selector arguments into a
/// [`FieldSpriteSelector`].
fn parse_selector(kind: &str, object_id: i32) -> Option<FieldSpriteSelector> {
    match kind {
        "vehicle" if object_id == -1 => Some(FieldSpriteSelector::Vehicle),
        "temporary" => u16::try_from(object_id)
            .ok()
            .map(FieldSpriteSelector::TemporaryObject),
        _ => None,
    }
}

fn probe_canvas_sprite(canvas: &FieldCanvas, kind: &str, object_id: i32) -> VarDictionary {
    if !debug_config::is_one(DebugVar::Route) {
        return VarDictionary::new();
    }
    let Some(selector) = parse_selector(kind, object_id) else {
        godot_error!("debug_field_palette_sprite: invalid selector ({kind:?}, {object_id})");
        return VarDictionary::new();
    };
    match canvas.inspect_sprite(selector) {
        Ok(FieldSpriteLookup::Absent) => status_dictionary("absent", 0),
        Ok(FieldSpriteLookup::Ambiguous { count }) => {
            status_dictionary("ambiguous", i32::try_from(count).unwrap_or(i32::MAX))
        }
        Ok(FieldSpriteLookup::Found(snapshot)) => snapshot_to_dictionary(&snapshot),
        Err(error) => {
            let message = error.to_string();
            godot_error!("debug_field_palette_sprite: {message}");
            error_dictionary(&message)
        }
    }
}

fn status_dictionary(status: &str, match_count: i32) -> VarDictionary {
    let mut dict = VarDictionary::new();
    dict.set("status", &status.to_variant());
    dict.set("match_count", &match_count.to_variant());
    dict
}

fn error_dictionary(message: &str) -> VarDictionary {
    let mut dict = status_dictionary("error", 0);
    dict.set("error", &message.to_variant());
    dict
}

fn to_rect2i(rect: Rect) -> Rect2i {
    Rect2i::from_components(rect.x, rect.y, rect.width, rect.height)
}

fn snapshot_to_dictionary(snapshot: &FieldSpriteSnapshot) -> VarDictionary {
    let Ok(width) = i32::try_from(snapshot.sheet_size.0) else {
        godot_error!("debug_field_palette_sprite: sheet width overflow");
        return error_dictionary("sheet width overflow");
    };
    let Ok(height) = i32::try_from(snapshot.sheet_size.1) else {
        godot_error!("debug_field_palette_sprite: sheet height overflow");
        return error_dictionary("sheet height overflow");
    };
    let rgba = PackedByteArray::from(snapshot.sheet_rgba.as_slice());
    let Some(image) = Image::create_from_data(width, height, false, Format::RGBA8, &rgba) else {
        godot_error!("debug_field_palette_sprite: failed to build RGBA8 sheet image");
        return error_dictionary("failed to build RGBA8 sheet image");
    };
    let cram_line = snapshot.cram_line.map_or(-1i32, i32::from);
    let mask = PackedByteArray::from(snapshot.unoccluded_mask.as_slice());

    let region_rect = to_rect2i(snapshot.region_rect);
    let viewport_rect = to_rect2i(snapshot.viewport_rect);
    let map_rect = to_rect2i(snapshot.map_rect);

    let mut dict = status_dictionary("found", 1);
    dict.set("sheet", &snapshot.sheet.as_str().to_variant());
    dict.set("cram_line", &cram_line.to_variant());
    dict.set("live_palette", &snapshot.live_palette.to_variant());
    dict.set("frame", &snapshot.frame.to_variant());
    dict.set("region_rect", &region_rect.to_variant());
    dict.set("viewport_rect", &viewport_rect.to_variant());
    dict.set("map_rect", &map_rect.to_variant());
    dict.set("sheet_image", &image.to_variant());
    dict.set("unoccluded_mask", &mask.to_variant());
    dict
}

#[cfg(test)]
mod tests {
    use super::parse_selector;
    use psiv_frame::field::FieldSpriteSelector;

    #[test]
    fn parse_selector_accepts_only_valid_narrow_vehicle_and_temporary_selectors() {
        assert_eq!(
            parse_selector("vehicle", -1),
            Some(FieldSpriteSelector::Vehicle)
        );
        assert_eq!(
            parse_selector("temporary", 0x0188),
            Some(FieldSpriteSelector::TemporaryObject(0x0188))
        );
        assert_eq!(
            parse_selector("temporary", 0),
            Some(FieldSpriteSelector::TemporaryObject(0))
        );
        assert_eq!(
            parse_selector("temporary", 0xFFFF),
            Some(FieldSpriteSelector::TemporaryObject(0xFFFF))
        );

        for (kind, id) in [
            ("vehicle", -2),
            ("vehicle", 0),
            ("vehicle", 1),
            ("temporary", -1),
            ("temporary", 0x1_0000),
            ("party", -1),
            ("npc", 0),
            ("", -1),
        ] {
            assert_eq!(parse_selector(kind, id), None, "({kind:?}, {id})");
        }
    }
}
