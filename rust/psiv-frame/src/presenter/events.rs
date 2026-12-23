//! Ordered runtime-event, scene-op and dialogue-signal observation for
//! [`PresentationState`].

use psiv_core::{DialogueWindow, PresentationAsset, PresentationOp, SceneOp, WarpTrigger};
use psiv_runtime::{DialogueAction, DialogueSignal, Routed, Runtime, RuntimeEvent, Session};

use crate::scene::planes::{PictureChange, PicturePlane};

use super::state::{
    HostAudio, HostEffects, PresentationState, SABOTAGE_ALARM_RED_FRAMES, ZIO_EYES_RED_FRAMES,
};

impl PresentationState {
    pub(super) fn apply_routed(
        &mut self,
        session: &Session,
        routed: &[Routed],
        effects: &mut HostEffects,
    ) {
        if routed.is_empty() {
            return;
        }
        self.animation.routed(session.runtime(), routed);
        effects.routed.extend_from_slice(routed);
    }

    pub(super) fn apply_events(
        &mut self,
        session: &Session,
        events: &[RuntimeEvent],
        effects: &mut HostEffects,
    ) {
        let runtime = session.runtime();
        for event in events {
            let previous = self.animation.display;
            let previous_leader = self.animation.leader_sheet();
            let rebuild = self.animation.event(runtime, event);
            let leader = self.animation.leader_sheet();
            if leader != previous_leader {
                effects
                    .logs
                    .push(format!("party leader is now sheet {leader}"));
            }
            let display = self.animation.display;
            if display.poison_flash() && !previous.poison_flash() {
                effects.poison_flashed = true;
            }
            match event {
                RuntimeEvent::FieldPoisonFlash
                | RuntimeEvent::StepCompleted { .. }
                | RuntimeEvent::EncounterBattleReady { .. }
                | RuntimeEvent::TeleportFadeOut
                | RuntimeEvent::Teleported { .. } => {}
                RuntimeEvent::EncounterRolled { formation, music } => {
                    effects.audio.push(HostAudio::Play(*music));
                    effects
                        .logs
                        .push(format!("encounter rolled: formation {formation:#05x}"));
                }
                RuntimeEvent::MapChanged { map, trigger } => {
                    let kind = match trigger {
                        WarpTrigger::MapChange => "doorway",
                        WarpTrigger::NormalGround => "ground",
                    };
                    effects
                        .logs
                        .push(format!("map change ({kind}) -> {:#05x}", map.id().0));
                    self.visuals.reload_field_objects();
                    self.visuals.restore_field_planes();
                    self.end_opening_and_clear_planes();
                    effects.cutscene_changed = true;
                    effects.text_changed = true;
                    effects.field_map_prepared = true;
                    if runtime.scene_active() {
                        effects
                            .logs
                            .push("scene map reload retains scene music".into());
                    } else if let Some(id) = map.music_change() {
                        effects.audio.push(HostAudio::Play(id));
                        effects.logs.push(format!("map music change: {id:#04x}"));
                    }
                }
                RuntimeEvent::MapRefreshed => {
                    effects.logs.push("field map refreshed".into());
                    self.visuals.restore_field_planes();
                    effects.field_map_prepared = true;
                }
                RuntimeEvent::MapRefreshFailed { error } => {
                    effects
                        .errors
                        .push(format!("field map refresh failed: {error}"));
                }
                RuntimeEvent::UnpackedTarget { map } => {
                    effects.errors.push(format!(
                        "transition target {:#05x} is not in the pack",
                        map.0
                    ));
                }
                RuntimeEvent::WarpUnmapped { cell } => {
                    // Retail `MapTransTile_MapChange` (`ps4.asm:91303-91319`)
                    // returns `0` when a type-1 cell has no matching doorway
                    // record (for example `AirCastle_F1` warp 0's doorway row).
                    // Surface it as a non-fatal warning rather than a fatal
                    // host error.
                    effects
                        .warnings
                        .push(format!("type-1 cell with no doorway record at {cell:?}"));
                }
                RuntimeEvent::SceneStarted { trigger } => {
                    effects
                        .logs
                        .push(format!("scene started (trigger {trigger})"));
                    self.letterbox = true;
                }
                RuntimeEvent::SceneStartedFromInteraction { area, event } => {
                    effects.logs.push(format!(
                        "scene started (interaction area {area}, event {event:#x})"
                    ));
                    self.letterbox = true;
                }
                RuntimeEvent::ScenePresentation { op, .. } => {
                    self.apply_scene_op(runtime, op, effects);
                }
                RuntimeEvent::SceneMusicRetained => {
                    self.scene_music_retained = true;
                }
                RuntimeEvent::SceneEnded => {
                    effects.logs.push("scene ended".into());
                    if rebuild {
                        self.finish_cutscene_presentation(runtime, effects);
                        self.visuals.restore_field_planes();
                        effects.field_map_prepared = true;
                    }
                    self.letterbox = false;
                }
                RuntimeEvent::SceneMissing { event } => {
                    effects.errors.push(format!(
                        "trigger fired event {event:#x} with no transcribed scene"
                    ));
                }
                RuntimeEvent::EventBattleEntered { index, music } => {
                    if let Some(id) = *music {
                        effects.audio.push(HostAudio::Play(id));
                    }
                    effects.logs.push(format!("scene battle {index} entered"));
                }
                RuntimeEvent::SceneBattleStarted { index, .. } => {
                    effects.logs.push(format!("scene battle {index} started"));
                }
                RuntimeEvent::SceneFaulted { fault } => {
                    self.letterbox &= runtime.scene_active();
                    effects.errors.push(format!("scene fault: {fault:?}"));
                }
                RuntimeEvent::SceneBattleFailed { index, error } => {
                    effects
                        .errors
                        .push(format!("scene battle {index} could not start: {error}"));
                }
                RuntimeEvent::PartyChanged => {}
                RuntimeEvent::InventoryChanged => {
                    effects
                        .logs
                        .push("inventory changed during scene/runtime tick".into());
                }
                RuntimeEvent::VehicleChanged {
                    index,
                    scene_sets_music,
                } => {
                    effects
                        .logs
                        .push(format!("vehicle changed to {index:#06x}"));
                    if *index == 0 && !*scene_sets_music && !self.stage.active() {
                        effects.request_map_music(runtime);
                    }
                }
                RuntimeEvent::VehicleGetOff => {
                    effects.logs.push("Event_GettingOffVehicle started".into());
                }
                RuntimeEvent::RosterChanged { who } => {
                    effects
                        .logs
                        .push(format!("roster record changed for {who:?}"));
                }
                RuntimeEvent::NpcRestored { .. } => {
                    if rebuild {
                        self.visuals.restore_field_planes();
                        effects.field_map_prepared = true;
                    }
                }
                RuntimeEvent::NpcsDespawned { first, count } => {
                    self.visuals.despawn_objects(*first, *count);
                }
                RuntimeEvent::Interact { .. }
                | RuntimeEvent::InteractNothing { .. }
                | RuntimeEvent::SceneDialogue { .. }
                | RuntimeEvent::SceneSystemLine { .. }
                | RuntimeEvent::SceneDialogueResume
                | RuntimeEvent::SceneChoiceRequested => {
                    effects
                        .errors
                        .push(format!("window-opening event reached the shell: {event:?}"));
                }
            }
        }
    }

    fn finish_cutscene_presentation(&mut self, runtime: &Runtime, effects: &mut HostEffects) {
        if self.scene_music_retained {
            let _ = self.fixture_music.take();
            effects.audio.push(HostAudio::SceneMusicRetained);
        } else {
            let restore = self
                .fixture_music
                .restore_music_id(Some(runtime.saved_sound_index()));
            effects.audio.push(HostAudio::RestoreSceneMusic(restore));
        }
        self.reset_scene_state();
        effects.cutscene_changed = true;
        effects.text_changed = true;
    }

    fn apply_scene_op(&mut self, runtime: &Runtime, op: &SceneOp, effects: &mut HostEffects) {
        // Plane A's text and picture consume first so `DmaPlanes` below shows
        // what they staged.
        self.text_plane.consume(op);
        if matches!(
            op,
            SceneOp::DmaPlanes
                | SceneOp::InitVramAndCram
                | SceneOp::LoadMap { .. }
                | SceneOp::Presentation(
                    PresentationOp::ClearPlanes | PresentationOp::ReloadMapChunks
                )
        ) {
            effects.text_changed = true;
            effects.cutscene_changed = true;
        }
        if matches!(
            op,
            SceneOp::InitVramAndCram
                | SceneOp::LoadMap { .. }
                | SceneOp::Presentation(PresentationOp::ReloadMapChunks)
        ) {
            self.staged_missing_text = false;
            self.visible_missing_text = false;
        } else if matches!(op, SceneOp::Presentation(PresentationOp::ClearPlanes)) {
            self.staged_missing_text = false;
            self.staged_missing_picture = None;
        }
        let had_picture_state = self.picture != PicturePlane::default();
        let picture_art = &self.picture_art;
        let visuals = &self.visuals;
        let picture_change = self.picture.consume(
            op,
            |source| picture_art.get(&source).copied(),
            |art, tile| visuals.art_loaded(art, tile),
        );
        match picture_change {
            PictureChange::Staged(source) => {
                self.staged_missing_picture = None;
                effects
                    .logs
                    .push(format!("scene picture staged: {source:#08x}"));
            }
            PictureChange::ArtMissing { source, art, tile } => {
                self.staged_missing_picture = Some(source);
                effects.errors.push(format!(
                    "scene picture {source:#08x} needs LoadArt {art:#08x} at tile {tile:#05x} first"
                ));
            }
            PictureChange::Cleared => {
                self.staged_missing_picture = None;
                self.visible_missing_picture = None;
                if had_picture_state {
                    effects.logs.push("scene picture cleared".into());
                    effects.cutscene_changed = true;
                }
            }
            PictureChange::Dma => {
                effects.cutscene_changed = true;
            }
            PictureChange::None => {}
        }

        match op {
            SceneOp::FadeIn | SceneOp::FadeOut | SceneOp::FlightPlanet | SceneOp::FlightPan => {}
            SceneOp::InitVramAndCram => {
                self.clear_panels();
                self.visuals.set_map_blanked(true);
                self.visuals.set_vram_blanked(true);
                effects.cutscene_changed = true;
            }
            SceneOp::LoadPalette {
                rom_addr, words, ..
            } => {
                effects
                    .logs
                    .push(format!("scene palette: {words} words from {rom_addr:#08x}"));
            }
            SceneOp::LoadArt { rom_addr, tile } => {
                self.visuals.load_art(*rom_addr, *tile);
                effects.logs.push(format!(
                    "scene art: {rom_addr:#08x} -> VRAM tile {tile:#05x}"
                ));
            }
            SceneOp::SetCameraPos { .. } | SceneOp::PanCamera { .. } => {}
            SceneOp::LoadTitleImage { .. } => {
                self.opening_visible = true;
                self.text_plane.clear();
                self.staged_missing_text = false;
                self.visible_missing_text = false;
                effects.cutscene_changed = true;
                effects.text_changed = true;
                effects.logs.push("scene title image loaded".into());
            }
            SceneOp::SetTextColour { colour } => {
                self.text_plane.set_colour(*colour);
                effects.text_changed = true;
            }
            SceneOp::DrawTextToPlane { entry, plane, vram } => {
                let record = self.visuals.current_dialogue_tree.and_then(|addr| {
                    runtime
                        .dialogue_pack()
                        .trees
                        .trees
                        .iter()
                        .find(|tree| tree.rom_address() == Some(addr))
                        .and_then(|tree| tree.entry(*entry))
                });
                match record {
                    Some(entry_record) => {
                        if let Err(error) = self.text_plane.draw_entry(entry_record, *plane, *vram)
                        {
                            self.staged_missing_text = true;
                            effects
                                .errors
                                .push(format!("{error}: {plane:#010x}, {vram:#06x}"));
                        }
                    }
                    None => {
                        self.staged_missing_text = true;
                        effects.warnings.push(format!(
                            "plane text entry {entry} has no decoded tree record"
                        ));
                    }
                }
                effects.text_changed = true;
                effects.cutscene_changed = true;
            }
            SceneOp::IntroTextFadeUp => {
                self.text_plane.set_fade(1);
            }
            SceneOp::IntroTextFadeDown => {
                self.text_plane.set_fade(-1);
            }
            SceneOp::PlaySound(id) => {
                effects.audio.push(HostAudio::SceneSound(*id));
            }
            SceneOp::SetSavedMusic(id) => {
                effects.audio.push(HostAudio::SaveSceneMusic(*id));
            }
            SceneOp::SetRenderSpritesInCutscene(_) => {}
            SceneOp::WaitFrames(frames) => {
                effects.logs.push(format!("scene wait-frames: {frames}"));
            }
            SceneOp::WaitForStart => {
                effects
                    .logs
                    .push("scene waiting for ending Start input".into());
            }
            SceneOp::MarkGameCleared => {
                effects.logs.push("scene marked game cleared".into());
            }
            SceneOp::PanelCreate(id) => {
                if self.registered_panels.contains(id) {
                    self.panels.push(*id);
                    self.staged_panel_slots.push(None);
                    effects.logs.push(format!("scene panel staged: {id:#05x}"));
                } else {
                    self.staged_panel_slots.push(Some(*id));
                    effects.errors.push(format!(
                        "scene panel {id:#05x} is not decoded in the runtime pack"
                    ));
                }
            }
            SceneOp::PanelDestroyLast => match self.staged_panel_slots.pop() {
                Some(None) => {
                    if let Some(id) = self.panels.pop() {
                        effects
                            .logs
                            .push(format!("scene panel destroyed: last {id:#05x}"));
                    }
                }
                Some(Some(id)) => effects
                    .logs
                    .push(format!("scene panel destroyed: last missing {id:#05x}")),
                None => effects
                    .warnings
                    .push("Panel_Destroy stack underflow: no staged panel".into()),
            },
            SceneOp::PanelDestroyAll => {
                self.clear_panels();
                effects.cutscene_changed = true;
                effects.logs.push("scene panels destroyed: all".into());
            }
            SceneOp::DmaPlanes => {
                self.panels.dma();
                self.dma_missing_assets();
                effects.cutscene_changed = true;
                // A visible plane-A picture replaced the field map planes until
                // a subsequent map redraw restores them.
                if self.picture.visible().is_some() {
                    self.visuals.set_map_blanked(true);
                }
                effects.logs.push(format!(
                    "scene DMA planes: {} visible panel(s){}",
                    self.panels.visible().len(),
                    if self.picture.visible().is_some() {
                        ", plane A picture"
                    } else {
                        ""
                    }
                ));
            }
            SceneOp::ObjectAnimation {
                slot,
                object_id,
                art_tile,
                frames,
            } => {
                effects.logs.push(format!(
                    "scene temporary object: slot {slot}, id {object_id:#06x}, art {art_tile:#05x}, frames {frames}"
                ));
                self.visuals.observe_scene_op(op);
            }
            SceneOp::CreateFieldObject { .. }
            | SceneOp::Object(psiv_core::ObjectOp::Spawn { .. })
            | SceneOp::StepFieldObject { .. }
            | SceneOp::SetDialogueTree(_) => {
                self.visuals.observe_scene_op(op);
            }
            SceneOp::SetArtTile { actor, tile } => {
                self.visuals.observe_scene_op(op);
                effects
                    .logs
                    .push(format!("scene art tile: {actor:?} -> {tile:#05x}"));
            }
            SceneOp::Presentation(pres) => self.apply_presentation_op(runtime, op, pres, effects),
            SceneOp::ReloadMapPalette
            | SceneOp::OverlapCharacters
            | SceneOp::SetFollowMode(_)
            | SceneOp::SetStepOffset(_)
            | SceneOp::RecoverStats
            | SceneOp::SwapCharSlots { .. }
            | SceneOp::RemoveItem { .. }
            | SceneOp::BranchIfActorCoord { .. }
            | SceneOp::BranchIfSavedDialogueByte { .. }
            | SceneOp::DriftNpcs { .. } => {
                effects
                    .logs
                    .push(format!("scene presentation op consumed: {op:?}"));
            }
            _ => {}
        }
    }

    fn apply_presentation_op(
        &mut self,
        runtime: &Runtime,
        full_op: &SceneOp,
        op: &PresentationOp,
        effects: &mut HostEffects,
    ) {
        match op {
            PresentationOp::SetCharacterVisible { .. }
            | PresentationOp::SetObjectDestination { .. }
            | PresentationOp::WalkObject { .. }
            | PresentationOp::DriftObject { .. }
            | PresentationOp::SetObjectFacingWord { .. } => {
                self.visuals.observe_scene_op(full_op);
            }
            PresentationOp::FieldReload { .. } => {
                self.visuals.reload_field_objects();
                self.finish_cutscene_presentation(runtime, effects);
                self.visuals.restore_field_planes();
                effects.field_map_prepared = true;
            }
            PresentationOp::PlaceNameWindow | PresentationOp::AddMacro { .. } => {}
            PresentationOp::ReloadMapChunks | PresentationOp::RebuildSprites => {
                self.visuals.restore_field_planes();
                effects.field_map_prepared = true;
            }
            PresentationOp::ClearPlanes => {
                self.panels.stage_clear();
                self.staged_panel_slots.clear();
                self.visuals.set_map_blanked(true);
            }
            PresentationOp::WindowDestroy { .. } => {
                self.scene_window.destroy();
                effects.cutscene_changed = true;
            }
            PresentationOp::WindowCreate { .. } => {
                self.scene_window.create();
                effects.cutscene_changed = true;
            }
            PresentationOp::LoadWindowTiles { asset, .. } => {
                effects
                    .logs
                    .push(format!("scene generic window tiles loaded: {asset:?}"));
            }
            PresentationOp::LoadPortrait { asset, .. } => {
                if *asset == PresentationAsset::ShopkeeperDialPortrait2
                    && !self.scene_window.has_portrait()
                {
                    effects.errors.push(
                        "scene shopkeeper portrait was not emitted in the presentation pack".into(),
                    );
                }
            }
            PresentationOp::DrawPortrait {
                x,
                y,
                width,
                height,
                ..
            } => {
                self.scene_window.draw_portrait(*x, *y, *width, *height);
                effects.cutscene_changed = true;
            }
            PresentationOp::SetPaletteWords {
                offset,
                first,
                second,
            } => {
                effects.logs.push(format!(
                    "scene palette words: offset {offset:#06x}, {first:#06x}, {second:#06x}"
                ));
            }
            _ => {
                effects
                    .logs
                    .push(format!("scene presentation record consumed: {op:?}"));
            }
        }
    }

    pub(super) fn apply_dialogue_signals(
        &mut self,
        session: &Session,
        signals: Vec<DialogueSignal>,
        effects: &mut HostEffects,
    ) {
        let runtime = session.runtime();
        for signal in signals {
            match signal {
                DialogueSignal::Closed { .. } => {
                    if runtime.scene_active() {
                        effects.logs.push(format!(
                            "scene dialogue closed (t{})",
                            self.animation.tick()
                        ));
                    }
                    // Get5/Run5 retain panels through their runtime fade and
                    // emit PanelDestroyAll only once the display is off.
                    if matches!(
                        runtime.scene_dialogue_window(),
                        Some(DialogueWindow::Standard)
                    ) {
                        self.clear_panels();
                        effects.cutscene_changed = true;
                        effects.logs.push("scene panels destroyed: all".into());
                    }
                }
                DialogueSignal::ChoiceAnswered(yes) => {
                    effects.logs.push(format!(
                        "dialogue choice: {}",
                        if yes { "YES" } else { "NO" }
                    ));
                }
                DialogueSignal::Action(action) => self.apply_dialogue_action(action, effects),
                DialogueSignal::Log(line) => effects.logs.push(format!("dialogue: {line}")),
                DialogueSignal::Fault(line) => effects.errors.push(format!("dialogue: {line}")),
            }
        }
    }

    fn apply_dialogue_action(&mut self, action: DialogueAction, effects: &mut HostEffects) {
        if let Some(id) = action.sound() {
            effects.audio.push(HostAudio::Play(id));
        }
        match action {
            DialogueAction::LoadPanel(id) => {
                if self.registered_panels.contains(&id) {
                    self.panels.push(id);
                    self.staged_panel_slots.push(None);
                } else {
                    self.staged_panel_slots.push(Some(id));
                    effects.errors.push(format!(
                        "scene panel {id:#05x} is not decoded in the runtime pack"
                    ));
                }
                self.panels.dma();
                self.visible_missing_panels.clear();
                self.visible_missing_panels
                    .extend(self.staged_panel_slots.iter().copied().flatten());
                effects.cutscene_changed = true;
                effects
                    .logs
                    .push(format!("dialogue action: LoadPanel({id:#05x})"));
            }
            DialogueAction::DestroyLastPanel => {
                match self.staged_panel_slots.pop() {
                    Some(None) => {
                        let _ = self.panels.pop();
                    }
                    Some(Some(_)) => {}
                    None => effects
                        .warnings
                        .push("Panel_Destroy stack underflow: no staged panel".into()),
                }
                self.panels.dma();
                self.visible_missing_panels.clear();
                self.visible_missing_panels
                    .extend(self.staged_panel_slots.iter().copied().flatten());
                effects.cutscene_changed = true;
                effects
                    .logs
                    .push("dialogue action: DestroyLastPanel".into());
            }
            DialogueAction::DestroyAllPanels => {
                self.clear_panels();
                effects.cutscene_changed = true;
                effects
                    .logs
                    .push("dialogue action: DestroyAllPanels".into());
            }
            DialogueAction::LoadSound(id) => {
                effects
                    .logs
                    .push(format!("dialogue action: LoadSound({id:#04x})"));
            }
            DialogueAction::LoadSound2(id) => {
                effects
                    .logs
                    .push(format!("dialogue action: LoadSound2({id:#04x})"));
            }
            DialogueAction::UpdatePalette => {
                effects.palette_refresh = true;
                effects.logs.push("dialogue action: palette refresh".into());
            }
            DialogueAction::ZioEyesRed => {
                self.red_flash.extend(ZIO_EYES_RED_FRAMES);
                effects.cutscene_changed = true;
                effects.logs.push("dialogue action: ZioEyesRed".into());
            }
            DialogueAction::PauseMusic => {
                effects.audio.push(HostAudio::PauseMusic);
                effects.logs.push("dialogue action: PauseMusic".into());
            }
            DialogueAction::ResumeMusic => {
                effects.audio.push(HostAudio::ResumeMusic);
                effects.logs.push("dialogue action: ResumeMusic".into());
            }
            DialogueAction::SabotageAlarmRedPalette => {
                self.red_flash.extend(SABOTAGE_ALARM_RED_FRAMES);
                effects.cutscene_changed = true;
                effects
                    .logs
                    .push("dialogue action: SabotageAlarmRedPalette".into());
            }
            DialogueAction::SetEventFlag(flag) => {
                effects
                    .logs
                    .push(format!("dialogue action: SetEventFlag({flag:#04x})"));
            }
            DialogueAction::ElsydeonBroken => {
                effects.logs.push("dialogue action: ElsydeonBroken".into());
            }
        }
    }
}
