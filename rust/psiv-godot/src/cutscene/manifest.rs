//! The presentation pack: `presentation/panels.json` and on-demand scene art
//! loading.
//!
//! Startup registers compact manifest metadata only (panel IDs, paths, palette
//! layouts, picture offsets and opening band path). Pixels are decoded lazily
//! through [`SceneArtSource`] when a plane becomes visible and dropped once
//! no longer shown. It decides no scene semantics: what is on screen is the
//! runtime's op order.

use godot::prelude::*;
use psiv_data::color::IndexLayout;
use psiv_data::panel_manifest::{PanelManifest, PanelRecord, ScenePictureRecord};
use psiv_frame::scene::planes::{OPENING_BACKGROUND_PATH, SceneArt, SceneArtSource, parse_hex};
use psiv_frame::software::ArtError;
use psiv_frame::text_plane::{TextFont, TextFontSource};

use crate::pack_assets::PackAssets;
use crate::plane::sheet;

/// Compact manifest metadata read from `presentation/panels.json` without
/// decoding any panel, picture or opening pixels up front.
pub(super) struct SceneAssets {
    /// Oracle-measured top of the narration image band, when the manifest
    /// carries an opening background at all.
    pub(super) opening_screen_y: Option<i32>,
    /// Panel records whose PNG resolves in the active pack overlay.
    pub(super) panels: Vec<PanelRecord>,
    pub(super) opening_background_path: Option<String>,
    pub(super) portrait_path: Option<String>,
    /// Plane-A scene picture records (retained even if their image is missing
    /// so staging and map hiding keep retail behaviour).
    pub(super) pictures: Vec<ScenePictureRecord>,
}

impl SceneAssets {
    /// Reads the manifest and collects compact metadata without decoding any
    /// panel, picture or opening image bytes.
    pub(super) fn load(pack: &PackAssets) -> SceneAssets {
        let mut assets = SceneAssets {
            opening_screen_y: None,
            panels: Vec::new(),
            opening_background_path: None,
            portrait_path: None,
            pictures: Vec::new(),
        };
        match pack.read_json::<PanelManifest>("presentation/panels.json") {
            Ok(manifest) => {
                if let Some(opening) = &manifest.opening_background {
                    assets.opening_screen_y = Some(opening.screen_y);
                }
                for panel in manifest.panels {
                    if pack.overlay().is_file(&panel.png) {
                        assets.panels.push(panel);
                    } else {
                        godot_error!("scene panel {} failed to load: {}", panel.id, panel.png);
                    }
                }
                for picture in manifest.scene_pictures {
                    let Some(source) = parse_hex(&picture.source_rom_addr) else {
                        godot_error!("scene picture record unreadable: {picture:?}");
                        continue;
                    };
                    if parse_hex(&picture.art).is_none() {
                        godot_error!("scene picture record unreadable: {picture:?}");
                        continue;
                    }
                    if !pack.overlay().is_file(&picture.png) {
                        godot_error!(
                            "scene picture {source:#08x} failed to load: {}",
                            picture.png
                        );
                    }
                    assets.pictures.push(picture);
                }
                for portrait in manifest.portraits {
                    if portrait.id == "shopkeeper_2" {
                        assets.portrait_path = Some(portrait.png);
                    }
                }
            }
            Err(error) => {
                godot_warn!("scene panel manifest missing or invalid: {error}");
            }
        }

        if pack.overlay().is_file(OPENING_BACKGROUND_PATH) {
            assets.opening_background_path = Some(OPENING_BACKGROUND_PATH.to_owned());
        } else {
            godot_error!("opening background failed to load: {OPENING_BACKGROUND_PATH}");
        }

        assets
    }
}

impl SceneArtSource for &PackAssets {
    fn load_scene_art(
        &mut self,
        path: &str,
        layout: IndexLayout,
        prefer_live: bool,
    ) -> Result<Option<SceneArt>, ArtError> {
        match SceneArt::read_pack(self.overlay(), path, layout, prefer_live) {
            Ok(art) => Ok(Some(art)),
            Err(png_error) => {
                // Preserve Godot's decoder fallback for non-PNG or non-8-bit/
                // interlaced mod images while logging missing/broken art once
                // per visibility span.
                if self.resolve_path(path).is_some()
                    && let Some(baked) = self.load_image(path).and_then(sheet)
                {
                    return Ok(Some(SceneArt::Baked(baked)));
                }
                godot_error!("scene art {path}: {png_error}");
                Ok(None)
            }
        }
    }
}

impl TextFontSource for &PackAssets {
    fn load_text_font(&mut self, path: &str) -> Result<Option<TextFont>, ArtError> {
        match TextFont::read_pack(self.overlay(), path) {
            Ok(font) => Ok(Some(font)),
            Err(png_error) => {
                if self.resolve_path(path).is_some()
                    && let Some(baked) = self.load_image(path).and_then(sheet)
                {
                    return Ok(Some(TextFont::from_baked(baked)));
                }
                godot_error!("text font {path}: {png_error}");
                Ok(None)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use psiv_data::color::IndexLayout;
    use psiv_data::panel_manifest::{PanelManifest, TemporaryObjectRecord};
    use psiv_frame::palette::{CramState, IndexedPixels};

    fn record(palette: &str) -> TemporaryObjectRecord {
        serde_json::from_str(&format!(
            r#"{{"object_id": 392, "art_tile": 933, "png": "t.png",
                "frame_width": 32, "frame_height": 32, "origin_x": 16,
                "origin_y": 32, "sequences": {{}} {palette}}}"#
        ))
        .expect("record parses")
    }

    /// What goes wrong when `record` draws a two-colour object whose colours
    /// are words 1 and 2 of line 3: its first draw, a CRAM revision changing
    /// word 1 of line 3, then one changing only line 2.
    fn temporary_recolor_failures(record: &TemporaryObjectRecord) -> Vec<&'static str> {
        let Some(layout) = record.layout() else {
            return vec!["no line"];
        };
        // Pixels: index 1, transparent index 0, index 2, and index 1 whose
        // alpha is zero (a hole in a partial sheet).
        let mut pixels = IndexedPixels::new(layout, [[1, 255], [0, 255], [2, 255], [1, 0]]);
        let mut rgba = [0; 16];
        let mut words = [0x0222; 64];
        words[49] = 0x000E;
        words[50] = 0x00E0;
        let mut cram = CramState::default();
        cram.update(true, &words, 1);
        let mut failures = Vec::new();
        assert!(pixels.recolor_into(&cram, &mut rgba).unwrap());
        let first = rgba;
        if first[..12] != [238, 0, 0, 255, 0, 0, 0, 0, 0, 238, 0, 255] {
            failures.push("pixels must read line 3");
        }
        if first.get(12..16) != Some(&[0; 4][..]) {
            failures.push("a transparent pixel drew");
        }
        if pixels.recolor_into(&cram, &mut rgba).unwrap() {
            failures.push("redrew an unchanged revision");
        }
        words[49] = 0x0E00;
        cram.update(true, &words, 2);
        let redrawn = pixels.recolor_into(&cram, &mut rgba).unwrap();
        let changed = rgba;
        if !redrawn || changed[..4] != [0, 0, 238, 255] {
            failures.push("a CRAM revision did not recolour its line");
        }
        if changed.get(4..8) != Some(&[0; 4][..]) || changed.get(12..16) != Some(&[0; 4][..]) {
            failures.push("a transparent pixel drew");
        }
        words[33] = 0x0EEE;
        words[34] = 0x0EEE;
        cram.update(true, &words, 3);
        if pixels.recolor_into(&cram, &mut rgba).unwrap() {
            failures.push("another line changed the object");
        }
        failures
    }

    #[test]
    fn a_temporary_object_recolours_only_its_line_and_keeps_transparency() {
        let igglanova = record(r#", "palette": {"cram_line": 3}"#);
        assert_eq!(temporary_recolor_failures(&igglanova), Vec::<&str>::new());
    }

    /// Negative control: the same object on the party's line 2 is caught.
    #[test]
    fn the_temporary_recolour_check_rejects_a_wrong_line() {
        let wrong = record(r#", "palette": {"cram_line": 2}"#);
        let failures = temporary_recolor_failures(&wrong);
        assert!(
            failures.contains(&"pixels must read line 3"),
            "{failures:?}"
        );
        assert!(
            failures.contains(&"a CRAM revision did not recolour its line"),
            "{failures:?}"
        );
        assert!(
            failures.contains(&"another line changed the object"),
            "{failures:?}"
        );
    }

    /// The pack's records, when a local pack is present: every temporary
    /// object names a line, and Igglanova's is the line `Cutscene_Alshline`
    /// loads before building it (`LoadPalette` at word 48).
    #[test]
    fn the_packed_temporary_objects_name_their_lines() {
        let Some(pack) = crate::test_support::runtime_pack() else {
            return;
        };
        let raw = std::fs::read_to_string(pack.join("presentation/panels.json"))
            .expect("presentation/panels.json reads");
        let manifest: PanelManifest = serde_json::from_str(&raw).expect("manifest parses");
        assert!(!manifest.temporary_objects.is_empty());
        for record in &manifest.temporary_objects {
            assert!(
                record.layout().is_some(),
                "{:#06x}/{:#05x}",
                record.object_id,
                record.art_tile
            );
        }
        let load = psiv_core::SCENES
            .iter()
            .find(|scene| scene.name == "Cutscene_Alshline")
            .and_then(|scene| {
                scene.ops.iter().find_map(|op| match *op {
                    psiv_core::SceneOp::LoadPalette { start, words, .. } => Some((start, words)),
                    _ => None,
                })
            })
            .expect("Alshline loads Igglanova's palette");
        let igglanova = manifest
            .temporary_objects
            .iter()
            .find(|record| record.object_id == 0x188)
            .expect("Igglanova's record");
        assert_eq!(
            igglanova.layout(),
            Some(IndexLayout::Line(load.0 / 16)),
            "Igglanova draws the line the scene writes"
        );
        assert_eq!(load, (48, 14));
    }
}
