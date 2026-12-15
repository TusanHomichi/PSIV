use super::*;

/// The picture `node`'s viewport shows, read back once; `None` while the
/// viewport has no picture.
fn viewport_image<T>(node: &Gd<T>) -> Option<Gd<godot::classes::Image>>
where
    T: Inherits<godot::classes::Node>,
{
    node.upcast_ref::<godot::classes::Node>()
        .get_viewport()?
        .get_texture()?
        .get_image()
}

/// Saves the picture `node`'s viewport shows to `path` as a PNG: what every
/// `PSIV_DEBUG_SHOT` capture writes. `None` while the viewport has no
/// picture.
pub(crate) fn save_viewport_png<T>(node: &Gd<T>, path: &str) -> Option<godot::global::Error>
where
    T: Inherits<godot::classes::Node>,
{
    Some(viewport_image(node)?.save_png(path))
}

/// Saves the picture `node`'s viewport shows, read back once, to every one of
/// `paths` as a PNG, handing each path and its result to `saved`. Nothing
/// while the viewport has no picture.
pub(crate) fn save_viewport_pngs<T>(
    node: &Gd<T>,
    paths: &[String],
    mut saved: impl FnMut(&str, godot::global::Error),
) where
    T: Inherits<godot::classes::Node>,
{
    if paths.is_empty() {
        return;
    }
    let Some(image) = viewport_image(node) else {
        return;
    };
    for path in paths {
        saved(path, image.save_png(path.as_str()));
    }
}

/// `PSIV_DEBUG_SHOT_FRAME`, the single-shot selectors' tick (default 180).
pub(crate) fn single_shot_frame() -> u64 {
    debug_config::value(DebugVar::ShotFrame)
        .and_then(|value| value.parse().ok())
        .unwrap_or(180)
}

/// The PNGs a capture hook writes at `tick`: the entries
/// `PSIV_DEBUG_SHOT_SCHEDULE` names for `tick` when it is set, otherwise the
/// one file the single-shot selectors name (`single`), if any.
pub(crate) fn shot_paths(tick: u64, single: impl FnOnce() -> Option<String>) -> Vec<String> {
    match debug_config::shot_schedule() {
        Some(schedule) => debug_config::scheduled_at(schedule, tick)
            .map(|entry| entry.shot.clone())
            .collect(),
        None => single().into_iter().collect(),
    }
}

/// The file `PSIV_DEBUG_SHOT=<path>` names at `tick`: `path` at tick `at`,
/// or with `PSIV_DEBUG_SHOT_LAST=<last>` every tick from `at` through
/// `last`, each to `<path stem>-t<tick>.png`, so a frame sweep is one run.
fn single_shot_path(path: &str, at: u64, last: Option<u64>, tick: u64) -> Option<String> {
    match last {
        None => (tick == at).then(|| path.to_owned()),
        Some(last) => (at..=last).contains(&tick).then(|| {
            let stem = path.strip_suffix(".png").unwrap_or(path);
            format!("{stem}-t{tick}.png")
        }),
    }
}

impl Field {
    /// Successful ordinary camp writes seen at the real session boundary,
    /// indexed by zero-based slot. A copied source file never increments it.
    pub(super) fn tape_save_ack_probe(&self) -> PackedInt64Array {
        if !debug_config::is_one(DebugVar::NativeTape) {
            return PackedInt64Array::new();
        }
        let mut values = PackedInt64Array::new();
        for count in self.tape_save_writes {
            values.push(count as i64);
        }
        values
    }

    /// A six-integer observation only: consumed gameplay frames, last pad
    /// byte, title phase/window/cursor, and shell tick. No giant state JSON on
    /// every frame, and no method here can advance a session.
    pub(super) fn tape_boundary_probe(&self) -> PackedInt64Array {
        if !debug_config::is_one(DebugVar::NativeTape) {
            return PackedInt64Array::new();
        }
        let title = self.session.as_ref().and_then(Session::title);
        let phase = title.map_or(
            if self.session.is_some() { -1 } else { -2 },
            |view| match view.phase {
                psiv_runtime::TitlePhase::Sega => 0,
                psiv_runtime::TitlePhase::Reveal => 1,
                psiv_runtime::TitlePhase::PressStart => 2,
                psiv_runtime::TitlePhase::Menu => 3,
                psiv_runtime::TitlePhase::Slots => 4,
                psiv_runtime::TitlePhase::EraseSlots => 5,
                psiv_runtime::TitlePhase::EraseConfirm => 6,
                psiv_runtime::TitlePhase::SoundTest => 7,
            },
        );
        let window = title.map_or(-1, |view| match view.window {
            psiv_runtime::TitleWindow::None => 0,
            psiv_runtime::TitleWindow::NoSave => 1,
            psiv_runtime::TitleWindow::SaveOptions => 2,
            psiv_runtime::TitleWindow::Slots => 3,
            psiv_runtime::TitleWindow::EraseConfirm => 4,
            psiv_runtime::TitleWindow::SoundTest => 5,
        });
        let mut values = PackedInt64Array::new();
        for value in [
            self.tape_frames as i64,
            self.tape_last_pad.map_or(-1, i64::from),
            phase,
            window,
            title.map_or(-1, |view| view.cursor as i64),
            self.presenter.borrow().tick() as i64,
        ] {
            values.push(value);
        }
        values
    }

    /// The exact bytes the normal save writer would persist now, observed
    /// only at the replay boundary and without writing a slot.
    pub(super) fn slot_bytes_probe(&self, slot: i32) -> PackedByteArray {
        if !debug_config::is_one(DebugVar::NativeTape) {
            return PackedByteArray::new();
        }
        let Some(runtime) = self.runtime() else {
            godot_error!("native tape slot probe: runtime absent");
            return PackedByteArray::new();
        };
        let Ok(slot) = usize::try_from(slot) else {
            godot_error!("native tape slot probe: invalid slot {slot}");
            return PackedByteArray::new();
        };
        match runtime.slot_bytes(slot) {
            Ok(bytes) => PackedByteArray::from(bytes),
            Err(error) => {
                godot_error!("native tape slot probe: {error}");
                PackedByteArray::new()
            }
        }
    }

    /// What owns the session now (`Session::activity`), by name: the state
    /// `tools/native/native_tape.gd` tags each memory sample with, so the #92
    /// check compares Godot's memory between like states. Empty unless
    /// `PSIV_DEBUG_ROUTE=1`, or before the session exists.
    pub(super) fn activity_probe(&self) -> GString {
        if !debug_config::is_one(DebugVar::Route) {
            return GString::new();
        }
        self.session.as_ref().map_or_else(GString::new, |session| {
            GString::from(session.activity().name())
        })
    }

    /// The tape driver's memory bracket (#92): puts the session at the title
    /// through the session's own front door (`Session::start_title`, the call
    /// a defeat's fade ends on), so the driver can load a save through the
    /// ordinary CONTINUE before and after a replay in the same process.
    /// `false` (and nothing done) unless `PSIV_NATIVE_TAPE=1`, without a
    /// session, or while the title is already up.
    pub(super) fn return_to_title_probe(&mut self) -> bool {
        if !debug_config::is_one(DebugVar::NativeTape) {
            return false;
        }
        let Some(session) = self.session.as_mut() else {
            return false;
        };
        if session.title().is_some() {
            return false;
        }
        session.start_title();
        let effects = self
            .presenter
            .borrow_mut()
            .take_down_for_title_for_session(session);
        let restored = effects.title_restored;
        self.apply_host_effects(effects);
        if restored {
            godot_print!("native tape: title restored for a memory probe");
        }
        restored
    }

    /// The extension's counted heap (`rust_heap.rs`): live bytes, live
    /// allocations, allocations ever made. Empty unless `PSIV_NATIVE_TAPE=1`.
    pub(super) fn rust_heap_probe(&self) -> PackedInt64Array {
        let mut values = PackedInt64Array::new();
        if debug_config::is_one(DebugVar::NativeTape) {
            for value in crate::rust_heap::snapshot() {
                values.push(i64::try_from(value).unwrap_or(i64::MAX));
            }
        }
        values
    }

    /// The shell's first-use caches by name (`named_caches.rs`), as JSON:
    /// `{name: {entries, textures, nodes, other_objects, bytes, ceiling}}`.
    /// Empty unless `PSIV_NATIVE_TAPE=1`.
    pub(super) fn named_caches_probe(&self) -> GString {
        if !debug_config::is_one(DebugVar::NativeTape) {
            return GString::new();
        }
        let mut reports = Vec::new();
        reports.extend(self.stage_plane.cache_reports());
        reports.extend(self.window_plane.cache_reports());
        use crate::named_caches::CacheReport;
        reports.push(CacheReport::textures(
            "field_plane",
            self.field_plane.texture().into_iter(),
            1,
        ));
        // Node pools made on first use and reused: one node per entry.
        reports.extend([
            CacheReport::pool(
                "letterbox_bars",
                self.letterbox.len(),
                0,
                crate::LETTERBOX_BARS,
            ),
            CacheReport::pool(
                "transition_rects",
                self.transition_nodes.len(),
                0,
                crate::field_overlay::TRANSITION_RECTS,
            ),
            CacheReport::pool("poison_flash", self.status_presentation.objects(), 0, 1),
        ]);
        let map: serde_json::Map<String, serde_json::Value> = reports
            .iter()
            .map(|report| (report.name.to_owned(), report.to_json()))
            .collect();
        GString::from(serde_json::Value::Object(map).to_string().as_str())
    }

    /// Read-only observation for input-driven native regression routes.
    pub(super) fn play_probe(&self) -> GString {
        if !debug_config::is_one(DebugVar::Route) {
            return GString::new();
        }
        let Some(rt) = self.runtime() else {
            return GString::new();
        };
        let title = self.session.as_ref().and_then(Session::title);
        let dialogue = rt.dialogue_open();
        let dialogue_view = rt.dialogue_view();
        let presenter = self.presenter.borrow();
        let cram = presenter.cram();
        let mut state = serde_json::json!({
            "tick": presenter.tick(), "map": rt.map_id().0,
            "previous_map": rt.previous_map_id(), "world": rt.world_index(),
            "dungeon_exit": rt.dungeon_exit_index(),
            "cell": [rt.state().cell().x, rt.state().cell().y],
            "stepping": rt.state().is_stepping(), "scene": rt.scene_active(),
            "dialogue": dialogue, "title": title.is_some(),
            "title_menu": title.map(|view| serde_json::json!({"phase": format!("{:?}", view.phase), "cursor": view.cursor})),
            "dialogue_choice": dialogue_view.as_ref().filter(|view| view.choice.is_some()).map(|view| serde_json::json!({
                "ready": view.choice.is_some_and(|choice| choice.ready),
                "cursor": view.choice.map(|choice| choice.cursor),
                "lines": view.lines,
            })),
            "dialogue_page": dialogue_view.as_ref().map(|view| serde_json::json!({
                "tree": view.tree,
                "lines": view.lines,
                "end": format!("{:?}", view.page_end),
                "ready": view.dismissable,
            })),
            "game_over": rt.game_over(),
            "poison_flash": self.poison_flash_visible(),
            "field_notice": rt.field_notice().map(|notice| format!("{notice:?}")),
            "party_resources": rt.game().party_members().into_iter().filter_map(|who| rt.game().roster().get(who).map(|stats| serde_json::json!({"id":who.0,"level":stats.level,"tp":stats.curr_tp,"max_tp":stats.max_tp,"techniques":stats.techniques,"skills":stats.skills,"skill_uses":stats.curr_skill_uses,"max_skill_uses":stats.max_skill_uses}))).collect::<Vec<_>>(),
            "party_status": rt.game().party_members().into_iter().filter_map(|who| rt.game().roster().get(who).map(|stats| serde_json::json!({"id":who.0,"hp":stats.curr_hp,"max_hp":stats.max_hp,"status":stats.status}))).collect::<Vec<_>>(),
            "transition": presenter.display().transition().is_some(), "money": rt.game().money(),
            "camp": self.session.as_ref().and_then(Session::camp_view).map(camp_debug_menu),
            "shop": self.session.as_ref().and_then(Session::shop_view).map(shop_debug_menu),
            "job_board": self.session.as_ref().and_then(Session::job_board_view).map(|view| serde_json::json!({
                "columns": view.columns,
                "rows": view.rows.iter().map(|row| format!("{:?}", row.colour)).collect::<Vec<_>>(),
            })),
            "destination": self.session.as_ref().and_then(Session::destination_view).map(|view| serde_json::json!({
                "phase": format!("{:?}", view.phase),
                "prompt_ready": view.prompt_ready,
                "list_columns": view.list_columns,
                "rows": view.rows,
            })),
            "temporary_objects": presenter.visuals().temporary_draws().iter().filter(|(_, o)| o.frames_left > 0).map(|(slot, o)| serde_json::json!({"slot": slot, "id": o.object_id, "elapsed": o.elapsed, "position":o.destination})).collect::<Vec<_>>(),
            "eclipse_torch_objects": rt.eclipse_torch_objects().map(|object| {
                let spawn = object.spawn();
                serde_json::json!({"slot": spawn.slot, "id": 0x338, "sequence": spawn.sequence as u16,
                    "delay": object.duration(), "mapping": object.mapping(), "position": [spawn.x, spawn.y]})
            }).collect::<Vec<_>>(),
            "map_patches": rt.map_effects().patch_blits.len(),
            "chunk_patches": rt.map_effects().chunk_patches,
            "cram": {"live": cram.live(), "revision": cram.revision(), "words": cram.words().to_vec()},
            "leader": self.leader_char,
            "active_npcs": rt.map().npcs().iter().enumerate().filter_map(|(i, npc)| npc.active.then_some(i)).collect::<Vec<_>>(),
            "npc_sheets": presenter.animation().objects().map(|npc| serde_json::json!({"index":npc.index,"sheet":npc.sheet})).collect::<Vec<_>>(),
            "followers": self.visible_follower_count(rt),
            "inventory": rt.game().inventory().slots().as_slice(),
            "loot": rt.loot_state().map(|loot| format!("{:?}", loot.outcome)),
            "chests": rt.map().chests().iter().map(|chest| serde_json::json!({"flag":chest.flag,"claimed":rt.game().chest_is_open(chest),"cell":[chest.cell.x,chest.cell.y],"open":rt.map().chest_is_open_at_slot(chest.object_slot(rt.map().chest_slot_base()))})).collect::<Vec<_>>(),
            "flags": rt.game().set_flags().filter(|f| f.bank == psiv_core::FlagBank::Event).map(|f| f.id).collect::<Vec<_>>(),
            "temp_flags": rt.game().set_flags().filter(|f| f.bank == psiv_core::FlagBank::Temp).map(|f| f.id).collect::<Vec<_>>(),
            "battle": presenter.battle_active().then(|| {
                battle::battle_debug_menu(presenter.stage(), self.stage_plane.stage_child_count())
            }),
            "text_plane_visible": self.stage_plane.text_visible(),
        });
        state["credits"] = rt.ending_credits().map_or(serde_json::Value::Null, |c| {
            serde_json::json!({
                "stage": c.stage,
                "text_counter": c.text_counter,
                "row_counter": c.row_counter,
                "fade_control": c.fade_control,
                "cred_text_a": c.cred_text_a,
                "cred_text_b": c.cred_text_b,
                "fg_y": c.fg_y_scroll,
                "bg_y": c.bg_y_scroll,
                "column_scroll": c.column_scroll,
                "revision": c.revision,
            })
        });
        GString::from(state.to_string().as_str())
    }

    /// Current patched collision and doorway areas; never moves the party.
    pub(super) fn walk_probe(&self) -> GString {
        if !debug_config::is_one(DebugVar::Route) {
            return GString::new();
        }
        let Some(rt) = self.runtime() else {
            return GString::new();
        };
        let map = rt.map();
        let data = serde_json::json!({
            "width": map.width(), "height": map.height(),
            "walkable": (0..map.height()).map(|y| (0..map.width()).map(|x| map.is_walkable(psiv_core::Cell::new(x, y))).collect::<Vec<_>>()).collect::<Vec<_>>(),
            "warps": map.warps().iter().map(|w| [w.source.x, w.source.y, w.source.width, w.source.height]).collect::<Vec<_>>(),
        });
        GString::from(data.to_string().as_str())
    }

    /// Read-only `FieldCanvas` diagnostics: node name, visibility, viewport,
    /// texture size, upload/skip counts, refusal error, cache stats, and
    /// canvas-local placed sprite rects. Empty unless `PSIV_DEBUG_ROUTE=1`.
    pub(super) fn field_canvas_probe(&self) -> GString {
        if !debug_config::is_one(DebugVar::Route) {
            return GString::new();
        }
        let canvas = self.field_plane.canvas();
        let stats = canvas.stats();
        let viewport = canvas.viewport().map(|vp| {
            serde_json::json!({
                "origin": [vp.origin().0, vp.origin().1],
                "width": vp.width(),
                "height": vp.height(),
            })
        });
        let sprites: Vec<_> = canvas
            .sprites()
            .iter()
            .map(|sprite| {
                let (kind, slot) = match sprite.object {
                    psiv_frame::field::FieldObject::Leader => ("leader", None),
                    psiv_frame::field::FieldObject::Follower(slot) => ("follower", Some(slot)),
                    psiv_frame::field::FieldObject::Vehicle => ("vehicle", None),
                    psiv_frame::field::FieldObject::Object(slot) => ("object", Some(slot)),
                    psiv_frame::field::FieldObject::RewrittenObject(slot) => {
                        ("rewritten_object", Some(slot))
                    }
                    psiv_frame::field::FieldObject::EclipseTorch(slot) => {
                        ("eclipse_torch", Some(slot))
                    }
                    psiv_frame::field::FieldObject::Temporary(slot) => ("temporary", Some(slot)),
                    psiv_frame::field::FieldObject::TemporaryPlatform(slot) => {
                        ("temporary_platform", Some(slot))
                    }
                };
                serde_json::json!({
                    "kind": kind,
                    "slot": slot,
                    "sheet": sprite.sheet,
                    "frame": sprite.frame,
                    "rect": [sprite.rect.x, sprite.rect.y, sprite.rect.width, sprite.rect.height],
                })
            })
            .collect();
        let report = serde_json::json!({
            "node": crate::field_canvas::FIELD_CANVAS_NODE_NAME,
            "visible": self.field_plane.sprite().is_some_and(|node| node.is_visible_in_tree()),
            "map_visible": canvas.map_visible(),
            "viewport": viewport,
            "texture_size": self.field_plane.texture_size().map(|(w, h)| [w, h]),
            "uploads": self.field_plane.uploads(),
            "skipped_uploads": self.field_plane.skipped_uploads(),
            "last_error": self.field_plane.last_error(),
            "stats": {
                "cached_map_id": stats.cached_map_id,
                "cached_map_pictures": stats.cached_map_pictures,
                "cached_map_bytes": stats.cached_map_bytes,
                "cached_strips": stats.cached_strips,
                "cached_strip_bytes": stats.cached_strip_bytes,
                "buffer_bytes": stats.buffer_bytes,
                "map_decodes": stats.map_decodes,
                "strip_decodes": stats.strip_decodes,
                "base_redraws": stats.base_redraws,
                "frame_redraws": stats.frame_redraws,
                "frame_reuses": stats.frame_reuses,
                "invalidations": stats.invalidations,
            },
            "sprites": sprites,
        });
        GString::from(report.to_string().as_str())
    }

    /// True when the live `FieldCanvas` `Sprite2D` texture bytes match
    /// `FieldCanvas::rgba()` (live renderer only; dummy headless retains the
    /// initial image). False unless `PSIV_DEBUG_ROUTE=1`.
    pub(super) fn field_upload_matches_probe(&self) -> bool {
        debug_config::is_one(DebugVar::Route) && self.field_plane.upload_matches()
    }

    /// Current `FieldCanvas` straight-alpha RGBA8 bytes (`width * height * 4`),
    /// empty unless `PSIV_DEBUG_ROUTE=1` or when no valid frame is held.
    pub(super) fn field_canvas_rgba_probe(&self) -> PackedByteArray {
        if !debug_config::is_one(DebugVar::Route) {
            return PackedByteArray::new();
        }
        PackedByteArray::from(self.field_plane.canvas().rgba())
    }

    fn visible_follower_count(&self, runtime: &psiv_runtime::Runtime) -> usize {
        let presenter = self.presenter.borrow();
        if presenter.battle_active() {
            return 0;
        }
        let visibility =
            psiv_frame::sprites::FieldSpriteVisibility::resolve(runtime, Some(presenter.visuals()));
        let count = presenter.animation().members().len().saturating_sub(1);
        (0..count)
            .filter(|&idx| {
                visibility.follower(
                    idx,
                    psiv_frame::sprites::member_sheet(runtime, idx + 1).is_some(),
                )
            })
            .count()
    }
}

impl Field {
    /// Every debug battle stands for a random encounter (tape 07's battles
    /// enter through `FieldRoutine_Battle`), so its theme is the runtime's
    /// encounter theme for the current vehicle state.
    fn play_debug_battle_theme(&mut self) {
        let vehicle = self
            .runtime()
            .is_some_and(|runtime| runtime.vehicle_active());
        let music = psiv_runtime::encounter_music(vehicle);
        godot_print!("debug: battle theme dispatch: {music:#04x}");
        self.play_sound(music);
    }

    /// Debug-only automation for the fix loop (no effect without the debug
    /// selectors): `PSIV_DEBUG_BATTLE=<formation hex>` or
    /// `--psiv-debug-battle=<formation hex>` starts that battle a few frames
    /// after boot with no play needed; `PSIV_DEBUG_SHOT=<path.png>` (with
    /// optional `PSIV_DEBUG_SHOT_FRAME=<n>`, default 180) saves a viewport
    /// screenshot so an agent can see what a player would, and
    /// `PSIV_DEBUG_SHOT_LAST=<n>` one per tick through tick n;
    /// `PSIV_DEBUG_SHOT_SCHEDULE=<schedule.json>` instead saves each entry's
    /// shot (and state) at its own tick, one picture shared by entries that
    /// share a tick, so several captures are one run. `PSIV_DEBUG_EVENT`
    /// starts a transcribed scene at tick 30 (or `PSIV_DEBUG_EVENT_FRAME`);
    /// combine it with
    /// `PSIV_DEBUG_AUTOCLOSE_SCENE=1` for deterministic headless scene runs,
    /// or add `PSIV_DEBUG_RETAIL_PACE=1` to keep the retail 3f/character
    /// typewriter and four-frame dismiss hold while using the debug selector.
    /// `PSIV_DEBUG_CAMP=1` opens the field camp at tick 30. A screenshot of
    /// an active battle is deferred until after that tick's battle drive so a
    /// settled receipt observes the same update boundary as the simulation.
    pub(super) fn debug_hooks_tick(&mut self) {
        self.capture_debug_state();
        let tick = self.presenter.borrow().tick();
        if tick == 30
            && let Some(formation) = debug_config::hex_u16(DebugVar::EncounterEntry)
            && let Some(event) = self
                .session
                .as_mut()
                .map(|session| session.debug_encounter_entry(formation))
        {
            let effects = self.session.as_ref().map(|session| {
                self.presenter
                    .borrow_mut()
                    .observe_events(session, &[event])
            });
            if let Some(effects) = effects {
                self.apply_host_effects(effects);
            }
        }
        let vehicle_battle = debug_config::value(DebugVar::VehicleBattle);
        let formation = debug_config::value(DebugVar::Battle)
            .or(vehicle_battle)
            .or_else(debug_config::battle_argument);
        if tick == 30
            && let Some(formation) = formation
        {
            match debug_config::parse_hex_u16(formation) {
                Some(id) => {
                    godot_print!("debug: starting battle {id:#05x}");
                    self.play_debug_battle_theme();
                    if id == 0x88 && vehicle_battle.is_none() {
                        self.start_oracle_debug_battle();
                    } else if id == 0x89 && vehicle_battle.is_none() {
                        self.start_newly_exact_debug_battle();
                    } else {
                        self.start_random_battle(id);
                    }
                }
                None => {
                    godot_error!("debug battle selector {formation} is not hex");
                }
            }
        }
        if tick == 30
            && let Some(spec) = debug_config::value(DebugVar::BattleWindow)
        {
            godot_print!("debug: starting battle with window {spec}");
            self.play_debug_battle_theme();
            self.start_window_debug_battle(spec);
        }
        if tick == 30 && crate::boot::debug_camp_fixture() {
            if self.runtime().is_some_and(|rt| rt.scene_active()) {
                godot_error!(
                    "debug camp refused: a map-entry trigger already started a scene; \
                     the fixture state does not match retail at this point"
                );
                return;
            }
            godot_print!("debug: opening camp menu");
            if let Some(session) = self.session.as_mut() {
                session.open_camp_menu();
            }
            if crate::boot::debug_camp_telepipe() {
                self.debug_open_telepipe_towns();
            }
        }
        if tick == 30
            && let Some(value) = debug_config::value(DebugVar::Shop)
            && let Ok(index) = value.parse::<usize>()
        {
            let opened = self
                .session
                .as_mut()
                .is_some_and(|session| session.open_shop_counter(index));
            if opened {
                godot_print!("debug: opening shop counter {index}");
                self.place_window_plane();
            } else {
                godot_error!("shop debug selector {index} did not name a live counter");
            }
        }
        let event_frame = debug_event_frame(debug_config::value(DebugVar::EventFrame));
        if event_frame.is_none() && tick == 30 {
            godot_error!("PSIV_DEBUG_EVENT_FRAME must be a decimal tick of at least 30");
        }
        if event_frame == Some(tick)
            && let Some(value) = debug_config::value(DebugVar::Event)
        {
            match debug_config::parse_hex_u16(value) {
                Some(event) => {
                    // A map-entry trigger that already started a scene would
                    // make `start_event` refuse and the capture show the wrong
                    // scene (#44): say so instead of blaming the event.
                    // A fixture whose map trigger starts the very scene asked
                    // for (`$99`) is already where the selector would put it.
                    if self
                        .runtime()
                        .and_then(psiv_runtime::Runtime::scene_event)
                        .is_some_and(|running| running.0 == event)
                    {
                        godot_print!("debug event {value}: started by its map trigger");
                        return;
                    }
                    if self.runtime().is_some_and(|rt| rt.scene_active()) {
                        godot_error!(
                            "debug event {value} refused: a map-entry trigger already started a scene; \
                             the fixture state does not match retail at this point"
                        );
                        return;
                    }
                    let started = self
                        .session
                        .as_mut()
                        .is_some_and(|session| session.debug_start_event(event));
                    if started {
                        let effects = self.session.as_ref().map(|session| {
                            self.presenter
                                .borrow_mut()
                                .start_debug_scene(session, event)
                        });
                        if let Some(effects) = effects {
                            self.apply_host_effects(effects);
                        }
                        godot_print!("debug: starting scene event {event:#06x}");
                    } else {
                        godot_error!("debug event {value} has no transcribed scene");
                    }
                }
                None => {
                    godot_error!("debug event {value} is not a hexadecimal event id");
                }
            }
        }
        // Field/camp receipts retain the historical pre-drive capture point.
        // Battle receipts are captured after observing the battle driver step,
        // because the battle clock advances in that drive.
        if !self.battle_presentation_active() {
            self.capture_debug_shot();
        }
    }

    /// Machine-readable evidence from the same runtime the Godot window is
    /// driving. Uses the screenshot tick, but does not require a renderer:
    /// `PSIV_DEBUG_STATE` at `PSIV_DEBUG_SHOT_FRAME`, or each state file the
    /// schedule names for this tick, the report built once for all of them.
    fn capture_debug_state(&self) {
        let tick = self.presenter.borrow().tick();
        let paths: Vec<&str> = match debug_config::shot_schedule() {
            Some(schedule) => debug_config::scheduled_at(schedule, tick)
                .filter_map(|entry| entry.state.as_deref())
                .collect(),
            None => debug_config::value(DebugVar::State)
                .filter(|_| tick == single_shot_frame())
                .into_iter()
                .collect(),
        };
        if paths.is_empty() {
            return;
        }
        let Some(runtime) = self.runtime() else {
            return;
        };
        let state = runtime.game().snapshot();
        let report = serde_json::json!({
            "tick": tick,
            "main_frame_count": self.session.as_ref().map(Session::main_frame_count),
            "map": runtime.map_id().0,
            "cell": [runtime.state().cell().x, runtime.state().cell().y],
            "scene_active": runtime.scene_active(),
            "cram": {"live": runtime.cram().live, "revision": runtime.cram().revision,
                "words": runtime.cram().words.to_vec(), "missing": runtime.cram().missing},
            "leader_sheet": self.leader_char,
            "beam_draws": runtime.bespoke_actors().iter().filter_map(|actor|
                actor.beam_draw().map(|(visible, age)| serde_json::json!({"index": actor.npc_index(), "visible": visible, "age": age}))).collect::<Vec<_>>(),
            "visible_followers": self.visible_follower_count(runtime),
            "characters": state.characters.iter().enumerate().filter_map(|(id, stats)| stats.as_ref().map(|stats| serde_json::json!({
                "id": id, "hp": stats.curr_hp, "tp": stats.curr_tp, "status": stats.status,
                "skill_uses": stats.curr_skill_uses,
            }))).collect::<Vec<_>>(),
            "battle": runtime.battle_roster().map(|roster| roster.iter().map(|fighter| serde_json::json!({
                "id": fighter.id.get(), "name": fighter.name,
                "active": fighter.active,
                "hp": fighter.stats.curr_hp, "tp": fighter.stats.curr_tp,
                "status": fighter.stats.status,
                "attack": fighter.stats.attack.battle, "agility": fighter.stats.agility.battle,
                "dexterity": fighter.stats.dexterity.battle,
                "skills": fighter.stats.skills, "skill_uses": fighter.stats.curr_skill_uses,
                "max_skill_uses": fighter.stats.max_skill_uses,
            })).collect::<Vec<_>>()),
            "money": state.money,
            "inventory": runtime.game().inventory().slots().to_vec(),
            "party": state.party,
            "event_flags": state.event_flags.as_slice(),
            "town_flags": state.town_flags,
        });
        let report = format!("{report:#}\n");
        for path in paths {
            match std::fs::write(path, &report) {
                Ok(()) => godot_print!("debug: runtime state -> {path}"),
                Err(error) => {
                    godot_error!("debug: runtime state failed: {error}");
                }
            }
        }
    }

    pub(super) fn capture_debug_shot(&mut self) {
        let at = self.presenter.borrow().tick();
        let paths = shot_paths(at, || {
            let path = debug_config::value(DebugVar::Shot)?;
            let last = debug_config::value(DebugVar::ShotLast).and_then(|v| v.parse().ok());
            single_shot_path(path, single_shot_frame(), last, at)
        });
        if paths.is_empty() {
            return;
        }
        if self.battle_presentation_active() {
            godot_print!(
                "debug: overlay clocks at tick {at}: {:?}",
                self.presenter.borrow().stage().overlay_clocks()
            );
        }
        save_viewport_pngs(&self.to_gd(), &paths, |path, err| {
            godot_print!("debug: screenshot -> {path} ({err:?})");
        });
    }

    /// Tape 36's path from the camp root to the TELEPIPE town list (ITEM,
    /// the TELEPIPE, USE): the session's own pad path, pressed in one tick.
    /// Debug receipt only; the frames it spends are the fixture's lead-in.
    fn debug_open_telepipe_towns(&mut self) {
        use psiv_runtime::TelepipeMode;
        let Some(session) = self.session.as_mut() else {
            return;
        };
        let mode = if !crate::boot::debug_camp_telepipe_message() {
            TelepipeMode::Towns
        } else if crate::boot::debug_camp_telepipe_close() {
            TelepipeMode::Close
        } else {
            TelepipeMode::Message
        };
        if let Err(message) = session.debug_open_telepipe(mode) {
            godot_error!("debug: {message}");
            return;
        }
        godot_print!("debug: TELEPIPE town list open");
        if mode != TelepipeMode::Towns {
            godot_print!("debug: teleport message open");
        }
        if mode == TelepipeMode::Close {
            godot_print!("debug: teleport message acknowledged");
        }
    }
}

fn camp_debug_menu(view: &psiv_runtime::CampView) -> serde_json::Value {
    serde_json::json!({
        "mode": format!("{:?}", view.page), "root": view.root_selection,
        "state": view.state_selection, "save": view.save_selection,
        "item": view.item_selection, "target": view.target_selection,
        "caster": view.ability_character_selection, "ability": view.ability_selection,
        "town": view.travel_selection,
        "status_selection": view.status_selection,
        "order_cursor": view.order_draft.cursor,
        "order_remaining": view.order_draft.remaining,
        "order_chosen": view.order_draft.chosen,
        "equipment_character": view.equipment_character_selection,
        "equipment_slot": view.equipment_slot_selection,
        "equipment_item": view.equipment_item_selection,
        "equipment_hand": view.equipment_hand_selection,
        "equipment_options": view.equipment_options.iter().map(|item| serde_json::json!({"id": item.id, "slot": item.slot, "name": item.name})).collect::<Vec<_>>(),
        "towns": view.travel_towns.iter().map(|town| serde_json::json!({"index": town.index, "name": town.name})).collect::<Vec<_>>(),
        "abilities": view.ability_options.iter().map(|a| serde_json::json!({"id": a.id, "name": a.name, "cost": a.cost, "remaining": a.remaining})).collect::<Vec<_>>(),
        "party": view.snapshot.party.iter().map(|c| serde_json::json!({"id": c.id, "name": c.name, "profession": c.profession, "age": c.age, "hp": c.current_hp, "max_hp": c.max_hp, "tp": c.current_tp, "status": c.status, "equipment": c.equipment, "attack": c.attack_power, "defense": c.defense_power})).collect::<Vec<_>>(),
        "message": view.message,
    })
}

fn shop_debug_menu(view: &psiv_runtime::ShopView) -> serde_json::Value {
    serde_json::json!({
        "mode": format!("{:?}", view.page),
        "root": view.root_selection,
        "item": view.item_selection,
        "confirm": view.confirm_selection,
        "stock": view.stock.iter().map(|item| serde_json::json!({
            "id": item.item_id, "name": item.name, "price": item.price,
        })).collect::<Vec<_>>(),
        "message": view.message,
        "money": view.money,
    })
}

/// Event fixtures start after the normal 30-tick setup. Extra idle frames
/// let a capture share the cartridge's palette-cycle phase without changing
/// a runtime clock or a game rule.
fn debug_event_frame(value: Option<&str>) -> Option<u64> {
    match value {
        None => Some(30),
        Some(value) => value.parse::<u64>().ok().filter(|tick| *tick >= 30),
    }
}

#[cfg(test)]
mod single_shot_tests {
    use super::single_shot_path;

    #[test]
    fn a_single_shot_is_its_path_at_its_tick_only() {
        assert_eq!(
            single_shot_path("/r/a.png", 180, None, 180),
            Some("/r/a.png".to_owned())
        );
        for tick in [0, 179, 181] {
            assert_eq!(single_shot_path("/r/a.png", 180, None, tick), None);
        }
    }

    #[test]
    fn a_sweep_names_each_tick_through_the_last() {
        for tick in [30, 31, 33] {
            assert_eq!(
                single_shot_path("/r/a.png", 30, Some(33), tick),
                Some(format!("/r/a-t{tick}.png"))
            );
        }
        assert_eq!(
            single_shot_path("/r/a", 30, Some(30), 30),
            Some("/r/a-t30.png".to_owned())
        );
        for tick in [29, 34] {
            assert_eq!(single_shot_path("/r/a.png", 30, Some(33), tick), None);
        }
    }
}

#[cfg(test)]
mod event_frame_tests {
    use super::debug_event_frame;

    #[test]
    fn the_default_and_explicit_event_frames_keep_the_setup() {
        assert_eq!(debug_event_frame(None), Some(30));
        assert_eq!(debug_event_frame(Some("30")), Some(30));
        assert_eq!(debug_event_frame(Some("35")), Some(35));
    }

    #[test]
    fn an_invalid_or_premature_event_frame_is_refused() {
        for value in ["", "-1", "0", "29", "3.5", "x", "18446744073709551616"] {
            assert_eq!(debug_event_frame(Some(value)), None, "{value}");
        }
    }
}
