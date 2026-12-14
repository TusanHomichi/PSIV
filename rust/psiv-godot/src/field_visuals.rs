//! Per-frame field drawing, split from the Godot bridge so the bridge stays
//! below the repository's one-thousand-line maintenance limit.

use std::collections::HashSet;

use godot::prelude::*;

use psiv_core::{PARTY_SLOTS, SCREEN_HEIGHT, SCREEN_WIDTH};
use psiv_frame::animation::DebugCampReceiptPin;
use psiv_frame::field::temporary::{
    ACTOR_Z_INDEX, TemporaryContext, TemporaryDecision, plan_temporary_objects,
    temporary_node_visible,
};
use psiv_frame::sprites::{FieldSpriteVisibility, field_vehicle, member_sheet};

use super::view::{SpriteStrip, StripNode};
use super::window_palette::{WINDOW_LINE_ROM, WindowFamily, WindowLine, WindowNode, unlit_line};
use super::{Field, Session};

/// The one material per CRAM line that the native windows draw their art
/// through (`window_palette`), and `debug_window_line`'s words for each
/// line, if any.
#[derive(Default)]
pub(crate) struct WindowLineState {
    materials: [Option<Gd<godot::classes::ShaderMaterial>>; 4],
    debug_live: [Option<[u16; 16]>; 4],
}

#[godot_api(secondary)]
impl Field {
    /// Evaluation only (`PSIV_DEBUG_ROUTE=1`): draws the window art on CRAM
    /// `line` in `words` (sixteen CRAM words) instead of the live CRAM's, or
    /// in the live CRAM's again when `words` is empty. Nothing else reads
    /// it: the runtime's CRAM, the map, the sprites and the windows on other
    /// lines keep their words. False when refused.
    #[func]
    fn debug_window_line(&mut self, line: i32, words: PackedInt32Array) -> bool {
        self.window_line_probe(line, words.as_slice())
    }
}

impl Field {
    /// Makes the sprite node a scene object in `slot` draws through, on its
    /// first draw; `temporary_nodes` holds it from then on. Reusing a pooled
    /// slot resets its z-index to [`ACTOR_Z_INDEX`] so a slot previously used
    /// by a `$124` moving platform never leaks z-index 4 onto another actor.
    pub(crate) fn ensure_temporary_node(&mut self, slot: usize) {
        self.animation.observe_temporary_node(slot);
        if let Some(node) = self.temporary_nodes.get_mut(&slot) {
            node.set_z_index(ACTOR_Z_INDEX);
        } else {
            let node = StripNode::alloc(ACTOR_Z_INDEX);
            self.base_mut().add_child(node.node());
            self.temporary_nodes.insert(slot, node);
        }
    }

    pub(super) fn sample_field(&mut self, input: Option<psiv_core::Input>) {
        if let Some(session) = self.session.as_ref() {
            let sheets =
                super::rewritten_npcs::CutsceneTemporarySheets(self.cutscene_layer.as_ref());
            self.animation.sample_with_scene(
                session,
                input,
                &mut self.presentation.visuals,
                &sheets,
            );
        }
    }

    /// Places the sampled field sprites and moves the camera.
    pub(super) fn sync_visuals(&mut self) {
        self.sync_map_palette();
        self.sync_map_art_frame();
        self.sync_belt_tiles();
        if let Some(layer) = self.cutscene_layer.as_mut() {
            let credits = self
                .session
                .as_ref()
                .and_then(|session| session.runtime().ending_credits());
            layer.bind_mut().sync_credits(credits);
        }
        let Some(session) = self.session.as_ref() else {
            return;
        };
        let camp_open = session.camp_view().is_some();
        let runtime = session.runtime();
        let visibility = FieldSpriteVisibility::resolve(runtime, Some(&self.presentation.visuals));
        let torch_objects: Vec<_> = runtime.eclipse_torch_objects().cloned().collect();
        let camera_position = runtime.camera().position();
        let step_frames = runtime.step_frames();
        let map_id = runtime.map_id().0;
        let field_suspended = runtime.field_suspended();
        let camp_receipt =
            crate::boot::debug_camp_fixture().then_some(DebugCampReceiptPin::tape_22());
        if let (Some(party), Some(view)) = (self.party.as_mut(), self.party_view.as_ref()) {
            let pose = &self.animation.members()[0];
            view.apply(party, pose.frame(&view.sequences), &self.cram.borrow());
            party.set_position(view.node_position(pose.anchor));
        }

        // The boarding event replaces the party body before it writes the
        // persistent selector. Both bodies report their own motion ticks.
        let mut vehicle_drawn = false;
        if let Some(vehicle) = field_vehicle(runtime)
            && let Some(sheet) = vehicle.sheet
        {
            if !self.sheet_views.contains_key(&sheet.id)
                && let Some(view) = SpriteStrip::from_sheet(&self.pack_assets, sheet)
            {
                self.sheet_views.insert(sheet.id.clone(), view);
            }
            if let Some(view) = self.sheet_views.get(&sheet.id)
                && let Some(node) = self.vehicle.as_mut()
            {
                view.apply(node, vehicle.frame(&view.sequences), &self.cram.borrow());
                node.set_position(view.node_position(vehicle.anchor));
                vehicle_drawn = true;
            }
        }

        let follower_count = self.animation.members().len().saturating_sub(1);
        while self.follower_nodes.len() < follower_count {
            let node = StripNode::alloc(5);
            self.base_mut().add_child(node.node());
            self.follower_nodes.push(node);
            // Equal feet positions still need a stable sprite priority.
            // Followers start overlapped on save/load; the party leader must
            // be in front instead of being covered by the last added member.
            if let Some(party) = self.party.as_ref().map(|party| party.node().clone()) {
                self.base_mut().move_child(&party, -1);
            }
        }
        let mut follower_drawn = [false; PARTY_SLOTS];
        if let Some(runtime) = self.session.as_ref().map(Session::runtime) {
            let cram = self.cram.borrow();
            for idx in 0..follower_count {
                let slot = idx + 1;
                let Some(sheet) = member_sheet(runtime, slot) else {
                    continue;
                };
                if let Some(drawn) = follower_drawn.get_mut(idx) {
                    *drawn = true;
                }
                if !self.sheet_views.contains_key(&sheet.id)
                    && let Some(view) = SpriteStrip::from_sheet(&self.pack_assets, sheet)
                {
                    self.sheet_views.insert(sheet.id.clone(), view);
                }
                let Some(view) = self.sheet_views.get(&sheet.id) else {
                    continue;
                };
                let node = &mut self.follower_nodes[idx];
                let pose = &self.animation.members()[slot];
                view.apply(node, pose.frame(&view.sequences), &cram);
                node.set_position(view.node_position(pose.anchor));
            }
        }

        let mut missing_mapping_slots = HashSet::new();
        for entry in &mut self.npc_nodes {
            let Some(view) = self.sheet_views.get(&entry.sheet) else {
                continue;
            };
            let Some(pose) = self.animation.npc(entry.index) else {
                continue;
            };
            let pinned = camp_receipt.and_then(|pin| {
                pin.frame(
                    map_id,
                    camp_open,
                    field_suspended,
                    entry.index,
                    &entry.sheet,
                )
            });
            let Some(frame) = pose.try_frame(&view.sequences, pinned) else {
                godot_error!(
                    "npc {} sheet {} missing strip frame for tracked mapping",
                    entry.index,
                    entry.sheet
                );
                missing_mapping_slots.insert(entry.index);
                continue;
            };
            view.apply(&mut entry.node, frame, &self.cram.borrow());
            if let Some(anchor) = pose.moved_to() {
                entry.node.set_position(view.node_position(anchor));
            }
        }

        // Temporary objects are keyed by the scene's literal slot, not by a
        // map sprite. Draw, fallback, `$124` platform layer and absence
        // decisions live in `psiv_frame::field::temporary`.
        let mut custom_slots = HashSet::new();
        let temporary_plan = {
            let ctx = TemporaryContext {
                visuals: &self.presentation.visuals,
                animation: &self.animation,
                step_frames,
                sprites_visible: visibility.field,
            };
            plan_temporary_objects(
                &ctx,
                |slot| {
                    self.npc_nodes
                        .iter()
                        .find(|entry| entry.index == slot)
                        .map(|entry| entry.base)
                },
                |object_id, art_tile| {
                    self.cutscene_layer
                        .as_ref()
                        .and_then(|layer| layer.bind().temporary_asset(object_id, art_tile))
                },
            )
        };
        for (decision, asset) in temporary_plan {
            match decision {
                TemporaryDecision::Draw(draw) => {
                    let Some(asset) = asset else {
                        continue;
                    };
                    self.ensure_temporary_node(draw.slot);
                    if let Some(node) = self.temporary_nodes.get_mut(&draw.slot) {
                        let strip = &asset.strip;
                        node.set_z_index(draw.layer.z_index());
                        strip.apply(node, draw.frame, &self.cram.borrow());
                        node.set_position(strip.node_position(draw.anchor));
                        node.set_visible(draw.visible);
                        custom_slots.insert(draw.slot);
                    }
                }
                TemporaryDecision::FallbackMapNpc {
                    slot,
                    sequence,
                    tick,
                    destination,
                    ..
                } => {
                    let Some(entry) = self.npc_nodes.iter_mut().find(|entry| entry.index == slot)
                    else {
                        continue;
                    };
                    let Some(view) = self.sheet_views.get(&entry.sheet) else {
                        continue;
                    };
                    let frame = view.frame_at(sequence, tick);
                    view.apply(&mut entry.node, frame, &self.cram.borrow());
                    if let Some(anchor) = destination {
                        entry.node.set_position(view.node_position(anchor));
                    }
                }
                TemporaryDecision::Absent { .. } => {}
            }
        }

        self.sync_rewritten_npcs(visibility.field, &mut custom_slots);
        custom_slots.extend(self.sync_eclipse_torch(&torch_objects));

        if let Some(camera) = self.camera.as_mut() {
            let (x, y) = camera_position;
            let center = Vector2::new(
                (x + SCREEN_WIDTH / 2) as f32,
                (y + SCREEN_HEIGHT / 2) as f32,
            );
            camera.set_position(center);
        }
        if let Some(party) = self.party.as_mut() {
            party.set_visible(visibility.party[0]);
        }
        for (index, follower) in self.follower_nodes.iter_mut().enumerate() {
            follower.set_visible(
                visibility.follower(index, follower_drawn.get(index).copied().unwrap_or(false)),
            );
        }
        if let Some(vehicle) = self.vehicle.as_mut() {
            vehicle.set_visible(visibility.vehicle && vehicle_drawn);
        }
        let npcs = self
            .session
            .as_ref()
            .map(|session| session.runtime().map().npcs());
        for npc in &mut self.npc_nodes {
            let active = npcs
                .and_then(|npcs| npcs.get(npc.index))
                .is_some_and(|npc| npc.active);
            npc.node.set_visible(
                visibility.npc(
                    active,
                    custom_slots.contains(&npc.index),
                    !missing_mapping_slots.contains(&npc.index)
                        && self
                            .animation
                            .npc(npc.index)
                            .is_some_and(|pose| pose.visible()),
                ),
            );
        }
        for (slot, node) in &mut self.temporary_nodes {
            node.set_visible(temporary_node_visible(
                visibility.field,
                custom_slots.contains(slot),
            ));
        }
        self.place_letterbox();
        self.sync_transition();
    }

    /// Copies the runtime's CRAM model into the field's live palette
    /// (`cram_art`), which sprite sheets and scene panels draw from, and
    /// uploads lines 0 and 1 to the indexed map shader. A legacy record
    /// without the 64-word shadow is not live ([`psiv_runtime::CramView`]),
    /// and every surface keeps its baked colours.
    fn sync_map_palette(&mut self) {
        let Some(runtime) = self.session.as_ref().map(Session::runtime) else {
            return;
        };
        let view = runtime.cram();
        let (live, words, revision) = (view.live, view.words, view.revision);
        let changed = self.cram.borrow_mut().update(live, &words, revision);
        if changed {
            if let Some(layer) = self.cutscene_layer.as_mut() {
                layer.bind_mut().palette_changed();
            }
            // The VDP's backdrop is CRAM word 0 (register 7 `$8700`: palette
            // 0, colour 0, `ps4.asm:86053`): it shows wherever no plane or
            // sprite pixel does, so a tone or a fade reaches it too. With no
            // live palette it stays the project's black.
            let [r, g, b] = if live {
                psiv_data::color::cram_rgb(words[0])
            } else {
                [0, 0, 0]
            };
            godot::classes::RenderingServer::singleton()
                .set_default_clear_color(Color::from_rgba8(r, g, b, 255));
            self.apply_window_line();
        }
        if !live {
            return;
        }
        self.map_palette.upload(&self.cram.borrow());
    }

    /// Gives every native window node ([`WindowFamily::nodes`]) the
    /// material of the CRAM line its art is drawn on, one per line. Run once
    /// the window nodes exist.
    pub(super) fn attach_window_line(&mut self) {
        for family in WindowFamily::ALL {
            for &node in family.nodes() {
                let material = self.window_line.materials[node.line()]
                    .get_or_insert_with(crate::cram_art::window_line_material)
                    .clone();
                match node {
                    WindowNode::Dialogue => {
                        if let Some(dialogue) = self.dialogue.as_mut() {
                            dialogue.set_material(&material);
                        }
                    }
                    WindowNode::Camp => {
                        if let Some(camp) = self.camp_menu.as_mut() {
                            camp.set_material(&material);
                        }
                    }
                    WindowNode::Shop => {
                        if let Some(shop) = self.shop.as_mut() {
                            shop.set_material(&material);
                        }
                    }
                    WindowNode::JobBoard | WindowNode::JobDone | WindowNode::JobClosed => {
                        if let Some(board) = self.job_board.as_mut() {
                            board.bind_mut().layer(node).set_material(&material);
                        }
                    }
                    WindowNode::Destination => {
                        if let Some(screen) = self.destination.as_mut() {
                            screen.bind_mut().windows().set_material(&material);
                        }
                    }
                    WindowNode::WorldMap => {
                        if let Some(screen) = self.world_map.as_mut() {
                            screen.bind_mut().windows().set_material(&material);
                        }
                    }
                }
            }
        }
        self.apply_window_line();
    }

    /// Points each line's window material at that line of the shared CRAM:
    /// the art's `Pal_Init_Line_3` words and the live ones, or, while no
    /// live palette is known, the baked words on line 2 and the guild's
    /// colours on lines 1 and 3 ([`WindowLine::new`], [`unlit_line`]).
    pub(super) fn apply_window_line(&mut self) {
        let Some(runtime) = self.session.as_ref().map(Session::runtime) else {
            return;
        };
        let data = runtime.data();
        let baked = data.scene_palettes().words(WINDOW_LINE_ROM).unwrap_or(&[]);
        let cram = self.cram.borrow();
        for (line, material) in self.window_line.materials.iter_mut().enumerate() {
            let Some(material) = material.as_mut() else {
                continue;
            };
            let unlit = unlit_line(line, data.guild());
            let Some(drawn) = WindowLine::new(line, cram.words(), cram.live(), baked, unlit) else {
                continue;
            };
            let drawn =
                self.window_line.debug_live[line].map_or(drawn, |live| drawn.with_live(live));
            crate::cram_art::set_window_line(material, &drawn);
        }
    }

    /// `debug_window_line`'s body: `words` empty clears `line`'s override.
    fn window_line_probe(&mut self, line: i32, words: &[i32]) -> bool {
        if !crate::debug_config::is_one(crate::debug_config::DebugVar::Route) {
            return false;
        }
        let Some(line) = usize::try_from(line).ok().filter(|&line| line < 4) else {
            godot_error!("debug_window_line: {line} is not a CRAM line");
            return false;
        };
        if self.window_line.materials[line].is_none() {
            godot_error!("debug_window_line: no window draws on line {line}");
            return false;
        }
        self.window_line.debug_live[line] = if words.is_empty() {
            None
        } else {
            let Ok(live) = <[i32; 16]>::try_from(words) else {
                godot_error!("debug_window_line takes sixteen words, not {}", words.len());
                return false;
            };
            let mut drawn = [0u16; 16];
            for (word, &value) in drawn.iter_mut().zip(&live) {
                let Ok(value) = u16::try_from(value) else {
                    godot_error!("debug_window_line: {value} is not a CRAM word");
                    return false;
                };
                *word = value;
            }
            Some(drawn)
        };
        self.apply_window_line();
        true
    }
}
