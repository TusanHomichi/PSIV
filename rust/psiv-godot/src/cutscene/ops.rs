//! The shell's half of the presentation seam: one ordered `SceneOp` at a time.
//!
//! `psiv-runtime` emits typed, ordered ops and owns the field; this module maps
//! each op onto the layer, the audio surface and the shell's own state, in the
//! order the runtime emitted it. It advances no scene and sets no scene flag.

use godot::prelude::*;
use psiv_core::{PresentationOp, SceneOp};

use crate::Field;
use crate::transitions::TransitionKind;

impl Field {
    /// Consume one presentation op in the exact event order the runtime
    /// emitted it. State-changing scene ops remain in the runtime; this only
    /// updates the shell's drawable/audio surfaces.
    pub(crate) fn consume_scene_op(&mut self, op: SceneOp, panel_dialogue_mode: bool) {
        // The tick prefix is what lets a debug capture be paired with an
        // oracle tape frame: the op log becomes a timeline, not just an order.
        if crate::debug_config::present(crate::debug_config::DebugVar::SceneTicks) {
            godot_print!("scene op t{}: {op:?}", self.anim_tick);
        }
        // Plane A's picture first: the DMA below shows what it staged.
        if let Some(layer) = self.cutscene_layer.as_mut() {
            layer.bind_mut().consume_text_op(&op);
            let presentation = &self.presentation;
            layer
                .bind_mut()
                .consume_picture_op(&op, |art, tile| presentation.art_loaded(art, tile));
        }
        match op {
            // `Pal_FadeIn` and `PalFadeOut_ClrSpriteTbl` step the runtime's
            // CRAM, which every surface draws from (#637). A palette that is
            // not live draws baked colours, so the shell's cover stands in.
            SceneOp::FadeIn if self.cram_live() => self.palette_fade_in_ends_cover(),
            SceneOp::FadeOut if self.cram_live() => {}
            SceneOp::FadeIn => self.start_transition(TransitionKind::SceneFadeIn),
            SceneOp::FlightPlanet | SceneOp::FlightPan => {}
            SceneOp::FadeOut => self.start_transition(TransitionKind::SceneFadeOut),
            // `InitVRAMAndCRAMAfterFadeOut`: the runtime emits the op once
            // its `PalFadeOut_ClrSpriteTbl` has reached black.
            SceneOp::InitVramAndCram => {
                if let Some(layer) = self.cutscene_layer.as_mut() {
                    layer.bind_mut().panel_destroy_all();
                }
                // On hardware this wipes the tile planes AND the sprite art:
                // map and actors are gone until the scene's own
                // LoadMap/RefreshMap reloads them (the oracle shows the
                // opening's first dialogue over pure black — no sprites —
                // before its LoadMap).
                self.set_field_map_visible(false);
                self.presentation.set_vram_blanked(true);
            }
            // The runtime's CRAM model applies the words from the pack and
            // lists any palette the pack lacks (`Runtime::cram`).
            SceneOp::LoadPalette { rom_addr, words, .. } => {
                godot_print!("scene palette: {words} words from {rom_addr:#08x}");
            }
            SceneOp::LoadArt { rom_addr, tile } => {
                self.presentation.load_art(rom_addr, tile);
                godot_print!("scene art: {rom_addr:#08x} -> VRAM tile {tile:#05x}");
            }
            // Camera ops are consumed by the runtime when it translates the
            // effect (the camera is simulation state, not presentation);
            // nothing to do here beyond acknowledging the op.
            SceneOp::SetCameraPos { .. } | SceneOp::PanCamera { .. } => {}
            SceneOp::LoadTitleImage { .. } => {
                if let Some(layer) = self.cutscene_layer.as_mut() {
                    layer.bind_mut().begin_opening();
                }
                godot_print!("scene title image loaded");
            }
            SceneOp::SetTextColour { colour } => {
                if let Some(layer) = self.cutscene_layer.as_mut() {
                    layer.bind_mut().set_text_colour(colour);
                }
            }
            SceneOp::DrawTextToPlane { entry, plane, vram } => {
                if let Some(layer) = self.cutscene_layer.as_mut() {
                    layer
                        .bind_mut()
                        .draw_text(self.presentation.current_dialogue_tree, entry, plane, vram);
                }
            }
            SceneOp::IntroTextFadeUp => {
                if let Some(layer) = self.cutscene_layer.as_mut() {
                    layer.bind_mut().fade_text(1);
                }
            }
            SceneOp::IntroTextFadeDown => {
                if let Some(layer) = self.cutscene_layer.as_mut() {
                    layer.bind_mut().fade_text(-1);
                }
            }
            SceneOp::PlaySound { id } => self.play_scene_sound(id),
            SceneOp::SetSavedMusic { id } => self.save_scene_music(id),
            SceneOp::SetRenderSpritesInCutscene { .. } => {
                // Apply the byte at this op, not the end of Session::frame.
                let visible = self.presentation.scene_sprites_visible(panel_dialogue_mode);
                self.apply_scene_sprite_visibility_value(visible);
            }
            SceneOp::WaitFrames { frames } => {
                godot_print!("scene wait-frames: {frames}");
            }
            SceneOp::WaitForStart => {
                godot_print!("scene waiting for ending Start input");
            }
            SceneOp::MarkGameCleared => {
                godot_print!("scene marked game cleared");
            }
            SceneOp::PanelCreate { id } => {
                if let Some(layer) = self.cutscene_layer.as_mut() {
                    layer.bind_mut().panel_create(id);
                }
            }
            SceneOp::PanelDestroyLast => {
                if let Some(layer) = self.cutscene_layer.as_mut() {
                    layer.bind_mut().panel_destroy_last();
                }
            }
            SceneOp::PanelDestroyAll => {
                if let Some(layer) = self.cutscene_layer.as_mut() {
                    layer.bind_mut().panel_destroy_all();
                }
            }
            SceneOp::DmaPlanes => {
                let picture = self.cutscene_layer.as_mut().is_some_and(|layer| {
                    layer.bind_mut().dma_planes();
                    layer.bind().picture_visible()
                });
                // A picture replaced plane A and plane B was cleared: the
                // room's tiles are gone until the planes are redrawn.
                if picture {
                    self.set_field_map_visible(false);
                }
            }
            SceneOp::ObjectAnimation {
                slot,
                object_id,
                art_tile,
                frames,
            } => {
                godot_print!(
                    "scene temporary object: slot {slot}, id {object_id:#06x}, art {art_tile:#05x}, frames {frames}"
                );
                self.presentation
                    .object_animation(slot, object_id, art_tile, frames);
            }
            SceneOp::CreateFieldObject {
                slot,
                object_id,
                art_tile,
                x,
                y,
            } => {
                self.presentation
                    .create_field_object(slot, object_id, art_tile, x, y);
            }
            SceneOp::Object(psiv_core::ObjectOp::Spawn {
                slot,
                routine,
                art_tile,
                ..
            }) => {
                if routine != 0 && art_tile != 0 {
                    self.presentation.spawn_cast_object(slot, routine, art_tile);
                }
            }
            SceneOp::StepFieldObject {
                slot,
                step_x,
                step_y,
                frames,
            } => {
                self.presentation
                    .step_field_object(slot, step_x, step_y, frames);
            }
            SceneOp::Presentation { op } => self.consume_presentation_op(op),
            SceneOp::SetArtTile { actor, tile } => {
                if let psiv_core::ActorRef::Npc(slot) = actor {
                    self.presentation.set_npc_art_tile(slot, tile);
                }
                godot_print!("scene art tile: {actor:?} -> {tile:#05x}");
            }
            SceneOp::SetDialogueTree { rom_addr } => {
                self.presentation.current_dialogue_tree = Some(rom_addr);
            }
            SceneOp::ReloadMapPalette
            | SceneOp::OverlapCharacters
            | SceneOp::SetFollowMode { .. }
            | SceneOp::SetStepOffset { .. }
            | SceneOp::RecoverStats
            | SceneOp::SwapCharSlots { .. }
            | SceneOp::RemoveItem { .. }
            // Control flow is the runner's; a drift is drawn from the runtime's
            // per-frame NPC positions (`NpcPixelPosition`), not animated here.
            | SceneOp::BranchIfActorCoord { .. }
            | SceneOp::BranchIfSavedDialogueByte { .. }
            | SceneOp::DriftNpcs { .. } => {
                godot_print!("scene presentation op consumed: {op:?}");
            }
            _ => {}
        }
    }

    fn consume_presentation_op(&mut self, op: PresentationOp) {
        match op {
            PresentationOp::SetCharacterVisible { who, visible } => {
                if visible {
                    self.presentation.hidden_characters.remove(&who.0);
                } else {
                    self.presentation.hidden_characters.insert(who.0);
                }
            }
            PresentationOp::FieldReload { setup, fade } => self.present_field_reload(setup, fade),
            // The session's flight view carries the arrival name; no other
            // place-name window has a drawable yet.
            PresentationOp::PlaceNameWindow => {}
            // `ReloadMapChunks` also replaced a scene's plane-A picture
            // (`picture_plane.rs`): the map is what shows again.
            PresentationOp::ReloadMapChunks | PresentationOp::RebuildSprites => {
                self.load_map_visuals();
            }
            // The cleared planes hide the map until a scene map redraw
            // (`load_map_visuals`) restores it; the CRAM and the sprites
            // stay, unlike `InitVramAndCram`.
            PresentationOp::ClearPlanes => {
                if let Some(layer) = self.cutscene_layer.as_mut() {
                    layer.bind_mut().stage_clear_planes();
                }
                self.set_field_map_visible(false);
            }
            // A picture's cells are `picture_plane.rs`'s.
            PresentationOp::LoadSceneAsset { .. }
            | PresentationOp::SetGameMode { .. }
            | PresentationOp::ClearHeldInput
            | PresentationOp::SavePartySpriteX { .. }
            | PresentationOp::RestorePartySpriteX
            | PresentationOp::SetDialoguePortrait { .. } => {
                godot_print!("scene presentation record consumed: {op:?}");
            }
            PresentationOp::WindowDestroy { .. } => {
                if let Some(layer) = self.cutscene_layer.as_mut() {
                    layer.bind_mut().window_destroy();
                }
            }
            PresentationOp::WindowCreate { .. } => {
                if let Some(layer) = self.cutscene_layer.as_mut() {
                    layer.bind_mut().window_create();
                }
            }
            PresentationOp::LoadWindowTiles { asset, .. } => {
                if let Some(layer) = self.cutscene_layer.as_mut() {
                    layer.bind().load_window_tiles(asset);
                }
            }
            PresentationOp::LoadPortrait { asset, .. } => {
                if let Some(layer) = self.cutscene_layer.as_mut() {
                    layer.bind_mut().load_portrait(asset);
                }
            }
            PresentationOp::DrawPortrait {
                x,
                y,
                width,
                height,
                ..
            } => {
                if let Some(layer) = self.cutscene_layer.as_mut() {
                    layer.bind_mut().draw_portrait(x, y, width, height);
                }
            }
            PresentationOp::SetPaletteWords {
                offset,
                first,
                second,
            } => {
                godot_print!(
                    "scene palette words: offset {offset:#06x}, {first:#06x}, {second:#06x}"
                );
            }
            PresentationOp::AddMacro { .. } => {
                // `psiv-core` updates `GameState::macros` when the op runs.
            }
            PresentationOp::SetObjectDestination { slot, x, y } => {
                self.presentation.object_destination(slot, x, y);
            }
            PresentationOp::WalkObject {
                slot,
                x,
                y,
                y_first,
            } => {
                self.presentation.walk_object(slot, x, y, y_first);
            }
            PresentationOp::DriftObject {
                slot,
                step_x,
                step_y,
            } => {
                self.presentation
                    .step_field_object(slot, step_x, step_y, u16::MAX);
            }
            PresentationOp::SetObjectFacingWord { slot, facing_word } => {
                self.presentation.set_object_facing_word(slot, facing_word);
            }
            // A runtime-owned fade up draws its own reveal from black, so it
            // ends the doorway cover a scene map load started; `FadeIn` used
            // to replace that cover (`transitions::after_palette_fade_in`).
            PresentationOp::VariablePaletteFade { fade_in: true, .. }
            | PresentationOp::TwoLinePaletteFade { fade_in: true, .. } => {
                godot_print!("scene presentation record consumed: {op:?}");
                self.palette_fade_in_takes_over();
            }
            // Palette records are applied by the runtime's CRAM model
            // (`Runtime::cram`), and the map, sprites, panels and dialogue
            // window draw from it (`cram_art`); its display bit is drawn by
            // `display.rs`.
            op @ (PresentationOp::BarrierBeamUpdates { .. }
            | PresentationOp::EnableDisplay
            | PresentationOp::PaletteCopy { .. }
            | PresentationOp::FadeToRed { .. }
            | PresentationOp::FadeFromRed { .. }
            | PresentationOp::PaletteRestoreTone { .. }
            | PresentationOp::ShadowHighlight { .. }
            | PresentationOp::EndingFinaleFieldPrep { .. }
            | PresentationOp::DmaPlanesLoop { .. }
            | PresentationOp::PaletteIncreaseTone { .. }
            | PresentationOp::PaletteToneFlash { .. }
            | PresentationOp::AddPaletteWord { .. }
            | PresentationOp::GaruberkEyeArtCycle { .. }
            | PresentationOp::VariablePaletteFade { .. }
            | PresentationOp::TwoLinePaletteFade { .. }
            | PresentationOp::RykrosPaletteCycle { .. }
            | PresentationOp::PaletteRampFromTable { .. }
            | PresentationOp::PaletteCycleFromTable { .. }
            | PresentationOp::CounterPaletteCycle { .. }
            | PresentationOp::PaletteGrowIn { .. }
            | PresentationOp::Quake { .. }
            | PresentationOp::NpcPixelPosition { .. }
            | PresentationOp::RajaSickTemporaryObject { .. }
            | PresentationOp::RajaSickResetRaja { .. }
            | PresentationOp::RajaSickArrangeParty { .. }
            | PresentationOp::EndingCreditsAssets { .. }
            | PresentationOp::EndingCreditsStage { .. }
            | PresentationOp::EndingCreditsPaletteRamp { .. }
            | PresentationOp::EndingStaffRollFadeOut { .. }
            | PresentationOp::EndingStaffRollFadeIn { .. }
            | PresentationOp::EndingFinale { .. }) => {
                godot_print!("scene presentation record consumed: {op:?}");
            }
        }
    }

    pub(crate) fn tick_cutscene_presentation(&mut self) {
        // The session owns the ending's Start gate: the pad's Start edge is
        // part of the frame it sends, and the shell only draws the result.
        // The scene's objects move only on a frame the field or a scene owns:
        // the title, the battle loop and the menus' own loops hold them
        // (`Activity::runs_field_objects`). A runtime-less fixture has no
        // owner to ask, and keeps them moving.
        if self
            .session
            .as_ref()
            .is_none_or(|session| session.activity().runs_field_objects())
        {
            self.presentation.advance_objects();
        }
        if let Some(layer) = self.cutscene_layer.as_mut() {
            layer.bind_mut().tick();
            layer.bind_mut().place();
        }
    }

    /// The runtime's cutscene-return reload (`FieldRoutine_Cutscene`, zero
    /// return): the scene is over for the renderer, the field map is drawn
    /// under black, and one `Pal_FadeIn` reveals it. `setup` frames of black
    /// and the 16-frame fade are one `SceneFadeIn` of their sum, so the screen
    /// blacks out once, for the frames the runtime measured; nothing is drawn
    /// at the scene's `SceneEnded`.
    fn present_field_reload(&mut self, setup: u16, fade: u16) {
        self.presentation.reload_field_objects();
        self.finish_cutscene_presentation();
        self.set_field_map_visible(true);
        self.load_map_visuals();
        self.field_reload_presented = true;
        if fade > 0 {
            self.start_transition(TransitionKind::SceneFadeIn);
            self.transition = Some(crate::transitions::Transition::with_frames(
                TransitionKind::SceneFadeIn,
                setup + fade,
            ));
        }
    }

    pub(crate) fn finish_cutscene_presentation(&mut self) {
        let restored = if self.presentation.scene_music_retained() {
            // Runtime already settled this scene's Saved_Sound_Index decision.
            // Boarding has no cartridge restore at exit; discard the shell's
            // older one-shot cue without replaying or falling back to raw map
            // music. Other scene restore behavior remains unchanged.
            self.presentation.take_debug_saved_music();
            true
        } else {
            self.restore_saved_music()
        };
        self.presentation.reset_scene();
        if let Some(layer) = self.cutscene_layer.as_mut() {
            layer.bind_mut().end_opening();
            layer.bind_mut().clear_planes();
        }
        if !restored {
            self.play_map_music();
        }
        self.apply_scene_sprite_visibility();
    }

    pub(super) fn apply_scene_sprite_visibility(&mut self) {
        let event = self.runtime().and_then(|rt| rt.scene_event());
        let panel = self.runtime().is_some_and(|rt| rt.panel_dialogue_mode());
        let visible = self.presentation.sprites_visible(event, panel);
        self.apply_scene_sprite_visibility_value(visible);
    }

    fn apply_scene_sprite_visibility_value(&mut self, visible: bool) {
        if let Some(party) = self.party.as_mut() {
            party.set_visible(visible);
        }
        for follower in &mut self.follower_nodes {
            follower.0.set_visible(visible);
        }
        for npc in &mut self.npc_nodes {
            npc.node.set_visible(visible);
        }
        let has_temporary = !self.presentation.temporary_objects.is_empty();
        for node in self.temporary_nodes.values_mut() {
            node.set_visible(visible && has_temporary);
        }
    }
}
