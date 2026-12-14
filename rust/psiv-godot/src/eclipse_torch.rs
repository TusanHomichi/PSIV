//! Godot upload for `$338` Eclipse Torch flames; pose and sequence selection
//! live in `psiv_frame::field::actors`.

use std::collections::HashSet;

use psiv_core::EclipseTorchObject;
use psiv_frame::field::actors::{eclipse_torch_draws, eclipse_torch_frame};

use crate::Field;

impl Field {
    pub(crate) fn sync_eclipse_torch(&mut self, objects: &[EclipseTorchObject]) -> HashSet<usize> {
        let mut slots = HashSet::new();
        for draw in eclipse_torch_draws(objects) {
            let Some(asset) = self
                .cutscene_layer
                .as_ref()
                .and_then(|layer| layer.bind().temporary_asset(draw.object_id, draw.art_tile))
            else {
                continue;
            };
            if !asset.art_loaded(&self.presentation.visuals) {
                continue;
            }
            let strip = &asset.strip;
            let Some(frame) = eclipse_torch_frame(&strip.sequences, &draw) else {
                continue;
            };
            self.ensure_temporary_node(draw.slot);
            if let Some(node) = self.temporary_nodes.get_mut(&draw.slot) {
                strip.apply(node, frame, &self.cram.borrow());
                node.set_position(strip.node_position(draw.anchor));
                slots.insert(draw.slot);
            }
        }
        slots
    }
}
