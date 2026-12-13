//! Plane-A words drawn from the command art: the icons and the cursor sprite.
//!
//! The window and font art come from the pack's dialogue PNGs
//! ([`super::chrome`]). The command icons and the cursor sprite are the two
//! Nemesis streams `loc_7382` loads (`ps4.asm:10978`), which the extractor
//! writes to `battle/art/command_ui.json` and `psiv-data` parses
//! ([`psiv_data::CommandUiArt`]). Every plane word that names one of those tiles
//! draws through here: tile index from the low eleven bits, flips from bits 11
//! and 12, and the palette line from bits 13 and 14.
//!
//! Only CRAM line 3 exists for this art: `Battle_DrawCommandIcons` writes the
//! icon words verbatim (`$E1xx`, `ps4.asm:11149`), and the cursor object's
//! tile properties are `$2F80` (`ps4.asm:70478`), tile `$17C` with the
//! window palette; the sprite table of every command-strip dump reads
//! palette 3. The line's colors are the table at `loc_76A4`
//! (`ps4.asm:11229`), copied to indices 1-15 by `loc_7634`.

use std::collections::BTreeMap;

use godot::classes::{Image, ImageTexture, image::Format};
use godot::prelude::*;

use psiv_data::CommandUiArt;

use psiv_data::color::cram_rgb;
use psiv_frame::battle::{Pattern, tile_rgba};

/// The command art's textures, built on first use.
#[derive(Default)]
pub(super) struct CommandTiles {
    art: Option<CommandUiArt>,
    cache: BTreeMap<Pattern, Gd<ImageTexture>>,
}

impl CommandTiles {
    /// The tiles of a pack's `battle/art/command_ui.json`.
    pub(super) fn new(art: CommandUiArt) -> CommandTiles {
        CommandTiles {
            art: Some(art),
            cache: BTreeMap::new(),
        }
    }

    /// The cache's size: at most every tile of the art in each of its four
    /// flips.
    pub(super) fn cache_report(&self) -> crate::named_caches::CacheReport {
        crate::named_caches::CacheReport::textures(
            "battle_command_tiles",
            self.cache.values(),
            self.art.as_ref().map_or(0, |art| art.tiles.len() * 4),
        )
    }

    pub(super) fn texture(&mut self, pattern: Pattern) -> Option<Gd<ImageTexture>> {
        if let Some(texture) = self.cache.get(&pattern) {
            return Some(texture.clone());
        }
        let art = self.art.as_ref()?;
        let rows = art.tile(pattern.tile)?;
        let bytes = tile_rgba(
            &rows,
            |index| art.palette_line_3.get(index - 1).copied().map(cram_rgb),
            pattern.flip_h,
            pattern.flip_v,
        )?;
        let image = Image::create_from_data(
            8,
            8,
            false,
            Format::RGBA8,
            &PackedByteArray::from(bytes.as_slice()),
        )?;
        let texture = ImageTexture::create_from_image(&image)?;
        self.cache.insert(pattern, texture.clone());
        Some(texture)
    }
}

#[cfg(test)]
mod tests {
    use psiv_data::CommandUiArt;

    /// The pack's command art is what the cartridge's VRAM holds: every tile
    /// of `battle/art/command_ui.json` equals the 32 bytes the oracle's VDP
    /// dump has at that tile (`oracle/states/battle_command_idle_vdp_25000.json`,
    /// tape 07 frame 25000, taken with the battle loaded). A missing local
    /// pack or oracle state skips; an existing but stale pack fails.
    #[test]
    fn command_art_matches_the_oracle_vram() {
        let Some(pack) = crate::test_support::runtime_pack() else {
            return;
        };
        let root = psiv_testkit::repo_root();
        let art = CommandUiArt::load(&pack).expect("existing command art pack must load");
        let state = root.join("oracle/states/battle_command_idle_vdp_25000.json");
        let Ok(text) = std::fs::read_to_string(&state) else {
            eprintln!("oracle state not present; skipping");
            return;
        };
        let json: serde_json::Value = serde_json::from_str(&text).expect("state parses");
        let hex = json["regions"]["vdp_vram"]["bytes_hex"]
            .as_str()
            .expect("a VRAM receipt");
        let vram: Vec<u8> = (0..hex.len() / 2)
            .map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).expect("hex"))
            .collect();
        assert_eq!(art.tile_count, 38);
        let cram = json["regions"]["cram"]["bytes_hex"]
            .as_str()
            .expect("a CRAM receipt");
        let cram: Vec<u8> = (0..cram.len() / 2)
            .map(|i| u8::from_str_radix(&cram[i * 2..i * 2 + 2], 16).expect("hex"))
            .collect();
        assert_eq!(art.palette_line_3.len(), 15);
        for (index, word) in art.palette_line_3.iter().enumerate() {
            let at = 0x62 + index * 2;
            assert_eq!(*word, u16::from_be_bytes([cram[at], cram[at + 1]]));
        }
        for tile in &art.tiles {
            let pixels = tile.pixels().expect("well-formed tile");
            let at = usize::from(tile.vram_tile) * 32;
            for (y, row) in pixels.iter().enumerate() {
                for (pair, indices) in row.chunks(2).enumerate() {
                    assert_eq!(
                        vram[at + y * 4 + pair],
                        indices[0] << 4 | indices[1],
                        "tile ${:X} row {y}",
                        tile.vram_tile
                    );
                }
            }
        }
    }
}
