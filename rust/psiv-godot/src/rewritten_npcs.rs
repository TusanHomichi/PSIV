//! Godot upload for rewritten map NPCs; candidate selection, art-tile
//! resolution, observation latching and read-only frame lookup live in
//! `psiv_frame::field::actors`.

use std::collections::HashSet;
use std::rc::Rc;

use godot::prelude::Gd;
use psiv_frame::field::actors::{TemporarySheetLookup, rewritten_npc_frame, rewritten_npcs};

use super::Field;
use super::cutscene::{CutsceneLayer, TemporarySpriteAsset};

/// Read-only adapter exposing [`CutsceneLayer`]'s loaded temporary sprite
/// assets to shared `psiv-frame` simulation-step observation.
pub(crate) struct CutsceneTemporarySheets<'a>(pub(crate) Option<&'a Gd<CutsceneLayer>>);

impl TemporarySheetLookup for CutsceneTemporarySheets<'_> {
    type Sheet<'a>
        = Rc<TemporarySpriteAsset>
    where
        Self: 'a;

    fn lookup_temporary_sheet(&self, object_id: u16, art_tile: u16) -> Option<Self::Sheet<'_>> {
        self.0
            .and_then(|layer| layer.bind().temporary_asset(object_id, art_tile))
    }
}

impl Field {
    pub(crate) fn sync_rewritten_npcs(
        &mut self,
        scene_sprites_visible: bool,
        custom_slots: &mut HashSet<usize>,
    ) {
        let candidates = self
            .runtime()
            .map(|rt| {
                rewritten_npcs(rt, &self.presentation.visuals, |slot| {
                    custom_slots.contains(&slot)
                })
            })
            .unwrap_or_default();
        for npc in candidates {
            let Some(asset) = self
                .cutscene_layer
                .as_ref()
                .and_then(|layer| layer.bind().temporary_asset(npc.object_id, npc.art_tile))
            else {
                continue;
            };
            if !asset.art_loaded(&self.presentation.visuals) {
                continue;
            }
            let Some(frame) = rewritten_npc_frame(
                &npc,
                &asset.strip.sequences,
                asset.playback_sequence.as_deref(),
                asset.playback_once,
                Some(self.animation.tick()),
                &self.presentation.visuals,
            ) else {
                continue;
            };
            self.ensure_temporary_node(npc.slot);
            if let Some(node) = self.temporary_nodes.get_mut(&npc.slot) {
                let strip = &asset.strip;
                strip.apply(node, frame, &self.cram.borrow());
                node.set_position(strip.node_position(npc.anchor));
                node.set_visible(scene_sprites_visible);
                custom_slots.insert(npc.slot);
            }
        }
    }
}
