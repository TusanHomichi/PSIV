//! Godot upload for rewritten map NPCs; candidate selection, art-tile
//! resolution and sequence/age decisions live in `psiv_frame::field::actors`.

use std::collections::HashSet;

use psiv_frame::field::actors::{rewritten_npc_frame, rewritten_npcs};

use super::Field;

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
            let frame = rewritten_npc_frame(
                &npc,
                &asset.strip.sequences,
                asset.playback_sequence.as_deref(),
                asset.playback_once,
                self.animation.tick(),
                &mut self.presentation.visuals,
            );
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
