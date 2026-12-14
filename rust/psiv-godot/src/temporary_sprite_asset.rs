use crate::view::SpriteStrip;

use psiv_frame::field::temporary::TemporarySheet;
use psiv_frame::scene::SceneVisuals;
use psiv_frame::sprites::SpriteSequences;

/// A scene-owned sprite sheet, kept separate from map sheets because it is
/// keyed by the literal ObjectAnimation pair rather than a placed NPC.
///
/// Like a map sheet, its [`SpriteStrip`] draws its palette indices from the
/// live CRAM ([`crate::cram_art`]) on the line its pack record names. The
/// layer hands out shared references, so a CRAM revision recolours the sheet
/// once.
pub(crate) struct TemporarySpriteAsset {
    pub(crate) strip: SpriteStrip,
    pub(crate) playback_sequence: Option<String>,
    pub(crate) playback_once: bool,
    pub(super) load_art: Option<(u32, u16)>,
}

impl TemporarySpriteAsset {
    pub(crate) fn art_loaded(&self, state: &SceneVisuals) -> bool {
        self.load_art
            .is_none_or(|key| state.art_loaded(key.0, key.1))
    }
}

impl TemporarySheet for TemporarySpriteAsset {
    fn sequences(&self) -> &SpriteSequences {
        &self.strip.sequences
    }

    fn playback_sequence(&self) -> Option<&str> {
        self.playback_sequence.as_deref()
    }

    fn playback_once(&self) -> bool {
        self.playback_once
    }

    fn load_art(&self) -> Option<(u32, u16)> {
        self.load_art
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use psiv_frame::sprites::mapping_frame;

    #[test]
    fn eclipse_torch_draw_uses_each_runtime_mapping_without_a_timer() {
        let sequences = BTreeMap::from([(
            "walk_up".to_owned(),
            (vec![(3, 12), (1, 12), (0, 12), (2, 12)], 48),
        )]);
        for (mapping, frame) in [3, 1, 0, 2].into_iter().enumerate() {
            assert_eq!(
                mapping_frame(&sequences, "walk_up", mapping as u8),
                Some(frame)
            );
        }
        assert_eq!(mapping_frame(&sequences, "walk_up", 4), None);
        assert_eq!(mapping_frame(&sequences, "walk_down", 0), None);
    }
}
