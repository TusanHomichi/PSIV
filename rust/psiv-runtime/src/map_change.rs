//! Map transitions: a warp's map load — effects, objects, party and camera —
//! and the battle-return refresh that keeps live objects.
//!
//! Two cartridge routines load a map, and they differ in which `Map_Load_Flags`
//! bit spares the field objects — and with them `Vehicle_Index` — from being
//! cleared:
//!
//! ```text
//! GameMode_LoadFieldMap  bits 0 (after a battle) or 2 (after a cutscene)   (:107505)
//! RefreshMap             bit 3, "keep objects (map refresh during events)" (:121767)
//! ```
//!
//! Everything else clears the object memory, the tile-animation memory and
//! `Vehicle_Index` (`clr.w (Vehicle_Index).w`, `ps4.asm:107517` and `:121777`):
//! walking through a map-change tile therefore parks the machine, and the
//! party steps out of town on foot. Each routine then consumes the flags it
//! read — `andi.b #$80` keeps only bit 7, "skip palette fade in" (`:107594`,
//! the tail of the load), which the field load spends itself (`bclr #7`,
//! `:107628`: no fade-in when it was set), and `RefreshMap` zeroes the byte
//! (`:121835`).
//!
//! `Runtime::map_load_flags` is that byte. A scene writes it with its own
//! `SetMapLoadFlags` op (`ps4.asm`'s `bset`/`bclr` pairs), and the battle
//! return is a field load with bit 0 set at battle entry (`ps4.asm:118057`,
//! `120803` → `loc_585C8`), which is why a fight does not dismount the party.
//! A zero-returning cutscene is a field load with bit 2 set by
//! `FieldRoutine_Cutscene` (`ps4.asm:120746`); that path is
//! [`Runtime::reload_field_after_cutscene`].

use psiv_core::{Cell, Direction, Flag, GameState, MapId, SceneOp, WarpTrigger};

use crate::bridge::{self, build_bespoke, build_wander, clear_bespoke_entry_flags};
use crate::effects;
use crate::geometry::{camera_for_record, driver_of};
use crate::map_load_adjust::{FieldLoad, adjust_field_load};
use crate::vehicle;
use crate::{BridgeError, Runtime, RuntimeEvent};

/// The map a field load read, after `GameMode_LoadFieldMap`'s redirects: the
/// payload of [`RuntimeEvent::MapChanged`]. Only this module builds one, at
/// the end of a load, so the event can only name the map now loaded, never
/// the one a warp or a scene asked for. Its field is private, so no other
/// module, in this crate or outside it, can construct one:
///
/// ```compile_fail,E0451
/// let _ = psiv_runtime::LoadedMap { map: psiv_core::MapId(0x160) };
/// ```
///
/// A reader takes the id:
///
/// ```
/// fn loaded(event: &psiv_runtime::RuntimeEvent) -> Option<psiv_core::MapId> {
///     match event {
///         psiv_runtime::RuntimeEvent::MapChanged { map, .. } => Some(map.id()),
///         _ => None,
///     }
/// }
/// # let _ = loaded;
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LoadedMap {
    map: MapId,
    music: Option<u8>,
}

impl LoadedMap {
    /// The map now loaded.
    #[must_use]
    pub fn id(self) -> MapId {
        self.map
    }

    /// The music `GameMode_LoadFieldMap`'s change edge plays, if the load
    /// raised it. A field load whose music branch writes `Saved_Sound_Index`
    /// (`$05180E`) also sets `$FFFFECED` (`$051812`); the load's tail tests
    /// and clears that bit (`$051958`) and, set, sends `Sound_StopAll`
    /// (`$051960`), spends a `VInt_Prepare` (`$051970`) and copies the saved
    /// word to `Sound_Index` (`$05197A`). Clear, it sends nothing and the
    /// music already playing goes on: `RefreshMap`, the battle return, a map
    /// with no music, a raw id equal to the saved word, and an
    /// `AdjustMusicIDs` that keeps the current track all leave it clear.
    #[must_use]
    pub fn music_change(self) -> Option<u8> {
        self.music
    }

    /// The event the load reports, through `trigger`'s transition.
    pub(crate) fn event(self, trigger: WarpTrigger) -> RuntimeEvent {
        RuntimeEvent::MapChanged { map: self, trigger }
    }
}

/// Which map-load routine's `Map_Load_Flags` test a load follows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MapLoad {
    /// `GameMode_LoadFieldMap`: bits 0 and 2 keep the objects and the vehicle.
    /// A warp, a teleport and the battle return take this path.
    Field,
    /// `RefreshMap`: bit 3 keeps the objects and the vehicle. A scene's
    /// `LoadMap` op takes this path.
    Refresh,
}

/// Bit 0 of `Map_Load_Flags`, set when a battle begins.
pub(crate) const LOAD_FLAG_AFTER_BATTLE: u8 = 0b0000_0001;
/// Bit 2, set by `FieldRoutine_Cutscene` on a zero return (`ps4.asm:120746`).
pub(crate) const LOAD_FLAG_AFTER_CUTSCENE: u8 = 0b0000_0100;
/// Bit 3, set by scenes before `RefreshMap` to preserve live objects (`ps4.asm:121767`).
pub(crate) const LOAD_FLAG_REFRESH_KEEP_OBJECTS: u8 = 0b0000_1000;
/// Bit 7: "skip palette fade in" (`ps4.asm:107628`).
pub(crate) const LOAD_FLAG_SKIP_FADE: u8 = 0b1000_0000;

/// What a cutscene-return reload decided: the two flag-dependent frame terms,
/// plus the new [`LoadedMap`] when `GameMode_LoadFieldMap`'s redirects changed
/// the loaded map (#152).
#[derive(Debug, Clone, Copy)]
pub(crate) struct CutsceneReload {
    /// The music branch wrote `Saved_Sound_Index`: one more `VInt_Prepare`.
    pub(crate) music_written: bool,
    /// Bit 7 was set: no `Pal_FadeIn`.
    pub(crate) skip_fade: bool,
    /// Present when the redirect loaded a different map than was live before
    /// the reload.
    pub(crate) redirected: Option<LoadedMap>,
}

/// `AdjustMusicIDs` (`US ROM $0545F0`) itself: the id it leaves in `d0` and
/// whether it returns nonzero in `d1` (the "already playing" answer, which
/// hands back the raw id). The field loader writes only a zero answer
/// ([`adjusted_map_music`]); `Event_GettingOffVehicle` writes `d0` either way.
pub(crate) fn adjust_music_ids(map: MapId, raw: u8, game: &GameState, saved: u8) -> (u8, bool) {
    if map.0 == 1 && game.is_set(Flag::event(0x9E)) {
        return if saved == 0x9D {
            (raw, true)
        } else {
            (0x9D, false)
        };
    }
    if game.vehicle_index() != 0 {
        return (0x8D, false);
    }
    if matches!(map.0, 0x24 | 0x25 | 0x28 | 0x29) && game.is_set(Flag::event(0x33)) {
        return if saved == 0x84 {
            (raw, true)
        } else {
            (0x84, false)
        };
    }
    if map.0 == 0x3F && game.is_set(Flag::event(0x42)) && game.is_clear(Flag::event(0x67)) {
        return (0xA5, false);
    }
    if matches!(map.0, 0x8C | 0x171) {
        return (0xB1, false);
    }
    (raw, false)
}

/// `AdjustMusicIDs` (`US ROM $0545F0`), after the field loader has already
/// skipped zero, battle bit 0, and a raw id equal to `Saved_Sound_Index`.
/// `None` is the routine's nonzero return: do not write the saved word.
pub(super) fn adjusted_map_music(map: MapId, raw: u8, game: &GameState, saved: u8) -> Option<u8> {
    if raw == 0 || raw == saved {
        return None;
    }
    let (id, already) = adjust_music_ids(map, raw, game, saved);
    (!already).then_some(id)
}

impl Runtime {
    /// `Event_GettingOffVehicle`'s music (`ps4.asm:145383-145395`): the map
    /// record's byte through `AdjustMusicIDs`, its `d0` written to
    /// `Saved_Sound_Index` whatever `d1` says, and played.
    pub(crate) fn dismount_music(&mut self, events: &mut Vec<RuntimeEvent>) {
        let Some(raw) = self.map_record().map(|record| record.music.id) else {
            return;
        };
        let (id, _) = adjust_music_ids(self.map.id(), raw, &self.game, self.saved_sound_index);
        self.saved_sound_index = id;
        for op in [SceneOp::PlaySound(id), SceneOp::SetSavedMusic(id)] {
            events.push(RuntimeEvent::ScenePresentation {
                op,
                panel_dialogue_mode: self.panel_dialogue_mode(),
            });
        }
    }

    /// Applies the cartridge's flag test to the live vehicle and consumes the
    /// bits, as the load routine's tail does. Returns whether bit 7 was set:
    /// a field load then skips its `Pal_FadeIn` (`ps4.asm:107628-107630`).
    fn apply_map_load_flags(&mut self, kind: MapLoad) -> bool {
        let skip_fade = self.map_load_flags & LOAD_FLAG_SKIP_FADE != 0;
        let spare = match kind {
            MapLoad::Field => self.map_load_flags & 0b0000_0101 != 0,
            MapLoad::Refresh => self.map_load_flags & 0b0000_1000 != 0,
        };
        if !spare && self.vehicle.is_some() {
            // `clr.w (Vehicle_Index).w`; the party walks out of a warp or a
            // refresh on foot, as the cartridge parks the machine.
            self.vehicle = None;
            self.game.set_vehicle_index(0);
        }
        // `andi.b #$80` then `bclr #7` (`:107594`, `:107628`): both routines
        // leave the byte zero.
        self.map_load_flags = 0;
        skip_fade
    }

    /// Applies the cartridge's battle-return map load before revealing the
    /// field. Presentation calls this after results; headless callers receive
    /// the same refresh automatically on their next field tick.
    pub(crate) fn return_to_field(&mut self) -> Vec<RuntimeEvent> {
        if self.battle.is_some() || !std::mem::take(&mut self.battle_field_refresh_pending) {
            return Vec::new();
        }
        match self.refresh_field_after_battle() {
            Ok(Some(loaded)) => vec![
                loaded.event(WarpTrigger::NormalGround),
                RuntimeEvent::MapRefreshed,
            ],
            Ok(None) => vec![RuntimeEvent::MapRefreshed],
            Err(error) => vec![RuntimeEvent::MapRefreshFailed {
                error: error.to_string(),
            }],
        }
    }

    /// The map-data walk of a `GameMode_LoadFieldMap` whose flags spare the
    /// objects (bit 0 after a battle, bit 2 after a cutscene): `LoadMapObjects`,
    /// `LoadTreasureChests` and the party placement all return without
    /// touching the object memory (`loc_53546` `:110819-110821`,
    /// `LoadMapObjects` `:110925-110930`, `LoadTreasureChests`
    /// `:110981-110983`), so the live objects, wander clocks and scene cast
    /// stay, while `MapDataManager` runs again over them.
    ///
    /// The retained objects keep what a scene wrote into them, so the
    /// dialogue ids it set (`$14(a4)`, `SceneEffect::NpcDialogueSet`) survive
    /// the walk, which rewrites only the objects its own entries name.
    fn rewalk_map_retaining_objects(
        &mut self,
        target: MapId,
        enable_display: bool,
    ) -> Result<(), BridgeError> {
        let data = std::sync::Arc::clone(&self.data);
        let record = data
            .map(psiv_data::MapId(target.0))
            .ok_or(BridgeError::NotPacked(target.0))?;
        let mut effects = effects::evaluate(record, &mut self.game);
        for (&index, &id) in &self.effects.dialogue_overrides {
            effects.dialogue_overrides.entry(index).or_insert(id);
        }
        effects.cram.follow(&self.effects.cram);
        // `GameMode_LoadFieldMap` turns the display on; `RefreshMap` leaves it
        // as the caller set it.
        if enable_display {
            effects.cram.enable_display();
        }
        self.rebuild_map_retaining_objects(record, effects)
    }

    /// Builds `record`'s map under `effects` over the live objects, keeps
    /// their chests and walkers, and installs both: the one tail every
    /// object-retaining rebuild (a re-walk, a scene's chunk, layout or chunk
    /// definition write) shares.
    pub(crate) fn rebuild_map_retaining_objects(
        &mut self,
        record: &psiv_data::MapRecord,
        effects: crate::EffectOutcome,
    ) -> Result<(), BridgeError> {
        let mut map = bridge::field_map_retaining_objects(record, Some(&effects), self.map.npcs())?;
        bridge::attach_chests(&mut map, record, &self.game, self.map.npcs(), &effects)?;
        bridge::reconcile_controllers(
            self.map.npcs(),
            &map,
            record,
            &mut self.wander,
            &mut self.bespoke,
        );
        self.party
            .rebind_map(&map)
            .map_err(|error| BridgeError::Rejected(error.to_string()))?;
        self.map = map;
        self.effects = effects;
        Ok(())
    }

    /// `GameMode_LoadFieldMap` after a zero-returning cutscene
    /// (`FieldRoutine_Cutscene`, `ps4.asm:120745-120746`), in the cartridge's
    /// order: the flag test, the music word, the map-data walk, the camera
    /// from `Character_1`, and the load tail's resets. Returns whether the
    /// music branch spent its extra `VInt_Prepare` (`:107619-107626`) and
    /// whether bit 7 skipped the fade.
    pub(crate) fn reload_field_after_cutscene(&mut self) -> Result<CutsceneReload, BridgeError> {
        let previous_loaded = self.map.id();
        let load = self.redirect_kept_load();
        let target = load.map;
        let raw_music = self
            .data
            .map(psiv_data::MapId(target.0))
            .ok_or(BridgeError::NotPacked(target.0))?
            .music
            .id;
        // `bset #2, (Map_Load_Flags).w`: the cutscene's own writes (bit 0 from
        // `Cutscene_MeetingKyra`, bit 7 from the scenes that skip the fade)
        // are already in the byte.
        self.map_load_flags |= LOAD_FLAG_AFTER_CUTSCENE;
        let music_written = self.write_map_music(target, raw_music);
        // Bit 2 spares the objects and the vehicle; the byte is spent.
        let skip_fade = self.apply_map_load_flags(MapLoad::Field);
        self.rewalk_map_retaining_objects(target, true)?;
        self.saved_map_index_2 = load.previous_map;
        let record = self
            .data
            .map(psiv_data::MapId(target.0))
            .ok_or(BridgeError::NotPacked(target.0))?;
        // `loc_53854` re-centres every camera on `Character_1`.
        let leader = match self.vehicle.as_ref() {
            Some(vehicle) => vehicle::driver_of(vehicle),
            None => driver_of(self.party.leader()),
        };
        self.camera =
            camera_for_record(leader, &self.map, record).map_err(BridgeError::Rejected)?;
        self.camera_glide = None;
        self.scene_scope.camera_locked = false;
        // `loc_518D2`: the load tail clears the status counters and re-arms
        // the ten free steps, and `GameMode_LoadFieldMap` starts the standing
        // tile over.
        self.prev_standing = None;
        self.field_status.clock.reset();
        if let Some(set) = self.battles.as_mut() {
            set.clock.reset();
        }
        // `FieldRoutine_PlaceName` runs after every field load.
        self.apply_travel_entry();
        let redirected = (target != previous_loaded).then_some(LoadedMap {
            map: target,
            music: music_written.then_some(self.saved_sound_index),
        });
        Ok(CutsceneReload {
            music_written,
            skip_fade,
            redirected,
        })
    }

    /// The load's music branch (`ps4.asm:107536-107547`): a map with music,
    /// bit 0 clear and a raw id other than `Saved_Sound_Index` asks
    /// `AdjustMusicIDs`, and a zero answer writes the saved word and raises
    /// `$FFFFECED`. Returns whether it wrote.
    fn write_map_music(&mut self, map: MapId, raw: u8) -> bool {
        if self.map_load_flags & LOAD_FLAG_AFTER_BATTLE != 0 {
            return false;
        }
        match adjusted_map_music(map, raw, &self.game, self.saved_sound_index) {
            Some(id) => {
                self.saved_sound_index = id;
                true
            }
            None => false,
        }
    }

    /// `GameMode_LoadFieldMap`'s four redirects (`ps4.asm:107526-107529`) on
    /// a load that keeps the objects: the cutscene return
    /// (`FieldRoutine_Cutscene` sets game mode 8, `:120746-120747`) and the
    /// battle return reload the current map through the same routine, so a
    /// flag the scene or the battle set can change which map loads. The party
    /// placement is skipped on these loads, so of what a redirect writes only
    /// `Field_Map_Index` and `Field_Map_Index_2` matter. Returns the load;
    /// the caller writes `Field_Map_Index_2` only once the map has loaded, so
    /// a load that fails leaves it as it was.
    fn redirect_kept_load(&self) -> FieldLoad {
        let leader = self.party.leader();
        adjust_field_load(
            &self.game,
            FieldLoad {
                map: self.map.id(),
                cell: leader.cell(),
                facing: leader.facing(),
                previous_map: self.saved_map_index_2,
                alignment: None,
            },
        )
    }

    pub(crate) fn refresh_field_after_battle(&mut self) -> Result<Option<LoadedMap>, BridgeError> {
        // GameMode_LoadFieldMap with Map_Load_Flags bit 0: the map-data
        // walk runs, while object initialization, party placement and camera
        // initialization do not. The loader's redirects run first, as on
        // every `GameMode_LoadFieldMap`.
        let previous_loaded = self.map.id();
        let load = self.redirect_kept_load();
        // `loc_51AB2` runs on every load, this one included
        // (`ps4.asm:107556`), before the map-data walk: the record's gate
        // bytes come back, and a zero plane gate reseeds that plane's step
        // counters (#59). A scene's `RefreshMap` (`:121797`) and the cutscene
        // reload rebuild the camera from the record, which writes the same.
        self.refresh_map_camera_gates_for(load.map)?;
        self.rewalk_map_retaining_objects(load.map, true)?;
        self.saved_map_index_2 = load.previous_map;
        // The battle set bit 0 when it began (`bset #0`, `ps4.asm:118057` and
        // `120803`), so this load keeps the objects — and the party stays
        // mounted, because the flag test below finds the bit still set.
        self.map_load_flags |= LOAD_FLAG_AFTER_BATTLE;
        self.apply_map_load_flags(MapLoad::Field);
        self.scene_triggers_pending = true;
        self.field_status.clock.reset();
        Ok((load.map != previous_loaded).then_some(LoadedMap {
            map: load.map,
            music: None,
        }))
    }

    /// A field load from the current map with no alignment: the tests' way
    /// to stand the party somewhere. Every warp loads through
    /// [`Runtime::change_map_aligned`].
    #[cfg(test)]
    pub(crate) fn change_map(
        &mut self,
        target: MapId,
        cell: Cell,
        facing: Direction,
    ) -> Result<LoadedMap, BridgeError> {
        self.change_map_aligned(target, cell, facing, None)
    }

    /// Loads `target` the way a scene's `LoadMap` op does: `RefreshMap`, whose
    /// object-keeping bit is 3.
    pub(crate) fn change_map_refresh(
        &mut self,
        target: MapId,
        cell: Cell,
        facing: Direction,
        previous_map: u16,
        clear_load_flags: u8,
    ) -> Result<LoadedMap, BridgeError> {
        // The scene's own `bclr`/`bset` writes precede the load call.
        self.map_load_flags &= !clear_load_flags;
        self.change_map_kind(target, cell, facing, previous_map, MapLoad::Refresh, None)
    }

    pub(crate) fn change_map_from(
        &mut self,
        target: MapId,
        cell: Cell,
        facing: Direction,
        previous_map: u16,
    ) -> Result<LoadedMap, BridgeError> {
        self.change_map_kind(target, cell, facing, previous_map, MapLoad::Field, None)
    }

    /// A warp's load: [`Runtime::change_map`], then the followers line up in
    /// the record's alignment ([`psiv_core::Party::line_up`]).
    pub(crate) fn change_map_aligned(
        &mut self,
        target: MapId,
        cell: Cell,
        facing: Direction,
        alignment: Option<Direction>,
    ) -> Result<LoadedMap, BridgeError> {
        let previous_map = self.map.id().0;
        self.change_map_kind(
            target,
            cell,
            facing,
            previous_map,
            MapLoad::Field,
            alignment,
        )
    }

    fn change_map_kind(
        &mut self,
        target: MapId,
        cell: Cell,
        facing: Direction,
        previous_map: u16,
        kind: MapLoad,
        alignment: Option<Direction>,
    ) -> Result<LoadedMap, BridgeError> {
        // `GameMode_LoadFieldMap` redirects four maps from the event flags
        // before it reads the record (`ps4.asm:107526-107529`); `RefreshMap`
        // does not.
        let FieldLoad {
            map: target,
            cell,
            facing,
            previous_map,
            alignment,
        } = match kind {
            MapLoad::Field => adjust_field_load(
                &self.game,
                FieldLoad {
                    map: target,
                    cell,
                    facing,
                    previous_map,
                    alignment,
                },
            ),
            MapLoad::Refresh => FieldLoad {
                map: target,
                cell,
                facing,
                previous_map,
                alignment,
            },
        };
        let keep_old_music =
            matches!(kind, MapLoad::Field) && self.map_load_flags & LOAD_FLAG_AFTER_BATTLE != 0;
        let keep_refresh_objects = matches!(kind, MapLoad::Refresh)
            && self.map_load_flags & LOAD_FLAG_REFRESH_KEEP_OBJECTS != 0;
        // A map the pack lacks refuses the load before it consumes anything:
        // the next load still reads this one's flags.
        let data = std::sync::Arc::clone(&self.data);
        let record = data
            .map(psiv_data::MapId(target.0))
            .ok_or(BridgeError::NotPacked(target.0))?;
        // The routine's flag test comes first in the cartridge: the object
        // memory and `Vehicle_Index` are cleared — or spared — before a byte
        // of map data is read (`ps4.asm:107507-107521`, `:121769-121780`).
        self.apply_map_load_flags(kind);
        // RefreshMap never writes this word. GameMode_LoadFieldMap skips the
        // battle bit and uses AdjustMusicIDs after the raw comparison; a write
        // raises the change edge the load's tail plays ([`LoadedMap::music_change`]).
        let music = if matches!(kind, MapLoad::Field) && !keep_old_music {
            adjusted_map_music(target, record.music.id, &self.game, self.saved_sound_index)
        } else {
            None
        };
        if let Some(id) = music {
            self.saved_sound_index = id;
        }
        if keep_refresh_objects {
            // `RefreshMap` with bit 3 set spares `Field_Objects_Memory` and
            // skips `loc_53546` / `LoadMapObjects` / `LoadTreasureChests`, so
            // live party formation, vehicle, and NPC active states/positions
            // survive while `MapDataManager` re-evaluates over them.
            self.rewalk_map_retaining_objects(target, false)?;
            clear_bespoke_entry_flags(&mut self.game, record);
            let leader = if let Some(vehicle) = self.vehicle.as_ref() {
                vehicle::driver_of(vehicle)
            } else if let Some(actor) = self.scene_party_actor(0) {
                let at = actor.pixel_pos();
                psiv_core::Driver {
                    x: at.x * psiv_core::ONE_PIXEL,
                    y: at.y * psiv_core::ONE_PIXEL,
                }
            } else {
                driver_of(self.party.leader())
            };
            self.camera =
                camera_for_record(leader, &self.map, record).map_err(BridgeError::Rejected)?;
        } else {
            // MapDataManager runs inside map load, and its walk is STATEFUL:
            // flag_clear writes (from the pack's decoded data) land mid-walk so
            // later entries' gates see them — the Xanafalgue-respawn mechanism
            // tape 18 measured. Cleared flags resurrect gated objects on OTHER
            // maps at their next build; this map's own build below already sees
            // the post-clear state.
            let mut effects = effects::evaluate(record, &mut self.game);
            effects.cram.follow(&self.effects.cram);
            // `GameMode_LoadFieldMap` turns the display on (the shell draws its
            // `Pal_FadeIn`); a scene's `RefreshMap` leaves it as it was.
            if matches!(kind, MapLoad::Field) {
                effects.cram.enable_display();
            }
            let map = bridge::field_map_entered(record, &effects, &self.game)?;
            clear_bespoke_entry_flags(&mut self.game, record);
            self.effects = effects;
            // LoadMapObjects creates a fresh cast. Scene despawns only change
            // the live objects; persistent removals come from MapDataManager's
            // extracted flag gates above (including recruited party members).
            self.party
                .enter_map(&map, cell, facing)
                .map_err(|e| BridgeError::Rejected(e.to_string()))?;
            if let Some(toward) = alignment {
                self.party.line_up(&map, toward);
            }
            self.wander = build_wander(&map, record)?;
            self.bespoke = build_bespoke(&map, record)?;
            self.eclipse_torch.clear();
            // Map entry places the view rather than scrolling it in, so the camera
            // starts framed on the party wherever the warp dropped them.
            self.camera = camera_for_record(driver_of(self.party.leader()), &map, record)
                .map_err(BridgeError::Rejected)?;
            self.map = map;
            if let Some(vehicle) = self.vehicle.as_mut() {
                if !vehicle.enter_map(&self.map, cell, facing) {
                    return Err(BridgeError::Rejected(format!(
                        "vehicle destination ({}, {}) is outside map {}",
                        cell.x, cell.y, target.0
                    )));
                }
                self.camera = camera_for_record(vehicle::driver_of(vehicle), &self.map, record)
                    .map_err(BridgeError::Rejected)?;
            }
        }
        // The first field control tick checks RunEvents before accepting a
        // step. loc_518D2 also resets the encounter countdown on EVERY load.
        self.prev_standing = None;
        self.scene_triggers_pending = true;
        self.field_status.clock.reset();
        if let Some(set) = self.battles.as_mut() {
            set.clock.reset();
        }
        self.saved_map_index_2 = previous_map;
        self.apply_travel_entry();
        // The shell discards its scene-created actors on MapChanged.
        self.scene_created_field_objects = false;
        self.talk_facings.clear();
        if self.mod_runtime.is_active() {
            self.mod_runtime.on_map_enter(target.0, 0, &mut self.game);
        }
        Ok(LoadedMap { map: target, music })
    }
}

#[cfg(test)]
mod map_music_tests {
    use super::*;

    #[test]
    fn adjust_music_ids_hands_back_the_raw_id_when_already_playing() {
        let mut game = GameState::new();
        game.set(Flag::event(0x9E)).unwrap();
        // Dezolis after the second Dark Force: `DezorisField2` already saved
        // returns the raw byte with `d1` set, which the loader skips and
        // `Event_GettingOffVehicle` writes anyway.
        assert_eq!(adjust_music_ids(MapId(1), 0x88, &game, 0x9D), (0x88, true));
        assert_eq!(adjust_music_ids(MapId(1), 0x88, &game, 0x80), (0x9D, false));
        assert_eq!(adjusted_map_music(MapId(1), 0x88, &game, 0x9D), None);
        // An ordinary map answers its own byte, zero included.
        assert_eq!(adjust_music_ids(MapId(0), 0, &game, 0x8D), (0, false));
    }

    #[test]
    fn adjust_music_ids_retains_retail_priority_and_skip_cases() {
        let mut game = GameState::new();
        assert_eq!(adjusted_map_music(MapId(0), 0, &game, 0x8D), None);
        assert_eq!(adjusted_map_music(MapId(0), 0x84, &game, 0x84), None);
        assert_eq!(adjusted_map_music(MapId(0), 0x80, &game, 0x84), Some(0x80));

        game.set_vehicle_index(1);
        assert_eq!(adjusted_map_music(MapId(0), 0x80, &game, 0x84), Some(0x8D));
        game.set(Flag::event(0x9E)).unwrap();
        assert_eq!(adjusted_map_music(MapId(1), 0x81, &game, 0x84), Some(0x9D));
        assert_eq!(adjusted_map_music(MapId(1), 0x81, &game, 0x9D), None);

        game.set_vehicle_index(0);
        game.set(Flag::event(0x33)).unwrap();
        for map in [0x24, 0x25, 0x28, 0x29] {
            assert_eq!(adjusted_map_music(MapId(map), 0x80, &game, 0), Some(0x84));
            assert_eq!(adjusted_map_music(MapId(map), 0x80, &game, 0x84), None);
        }
        game.set(Flag::event(0x42)).unwrap();
        assert_eq!(adjusted_map_music(MapId(0x3F), 0x80, &game, 0), Some(0xA5));
        game.set(Flag::event(0x67)).unwrap();
        assert_eq!(adjusted_map_music(MapId(0x3F), 0x80, &game, 0), Some(0x80));
        for map in [0x8C, 0x171] {
            assert_eq!(adjusted_map_music(MapId(map), 0x80, &game, 0), Some(0xB1));
        }
    }
}

#[cfg(test)]
mod kept_load_redirects {
    use super::*;
    use psiv_core::StepFrames;
    use psiv_data::GameData;

    const RESHEL_1: u16 = 0x14D;

    /// A runtime on `Reshel1` at Dezolis warp 0's arrival, with Dark Force 2
    /// fought when `dark_force_2`.
    fn on_reshel(dark_force_2: bool) -> Option<Runtime> {
        let data = crate::test_pack::try_game_data("manifest.json")?;
        let mut rt = Runtime::new(
            data,
            RESHEL_1,
            Cell::new(30, 49),
            Direction::Up,
            StepFrames::default(),
        )
        .unwrap();
        if dark_force_2 {
            rt.game.set(Flag::event(0x9E)).unwrap();
        }
        Some(rt)
    }

    /// `AdjustReshelMap` runs on the battle return's load: with `$9E` set
    /// after the map loaded, `return_to_field` reads `Reshel1 + 1` and emits
    /// `MapChanged` alongside `MapRefreshed` (#152); without it (the negative
    /// control) the map stays and only `MapRefreshed` is emitted.
    #[test]
    fn the_battle_return_load_follows_the_redirects() {
        for (flag, want) in [(true, RESHEL_1 + 1), (false, RESHEL_1)] {
            let Some(mut rt) = on_reshel(flag) else {
                return;
            };
            rt.battle_field_refresh_pending = true;
            let events = rt.return_to_field();
            assert_eq!(rt.map_id(), MapId(want), "Dark Force 2 {flag}");
            assert!(
                events.contains(&RuntimeEvent::MapRefreshed),
                "battle return always emits MapRefreshed: {events:?}"
            );
            let changed: Vec<LoadedMap> = events
                .iter()
                .filter_map(|e| match e {
                    RuntimeEvent::MapChanged {
                        map,
                        trigger: WarpTrigger::NormalGround,
                    } => Some(*map),
                    _ => None,
                })
                .collect();
            if flag {
                assert_eq!(
                    changed.len(),
                    1,
                    "redirected battle return emits MapChanged"
                );
                assert_eq!(changed[0].id(), MapId(want));
                assert_eq!(changed[0].music_change(), None);
            } else {
                assert!(
                    changed.is_empty(),
                    "unredirected battle return must not emit MapChanged: {events:?}"
                );
            }
            // The retained party must be rebound to the loaded map so the
            // next walking tick does not trip FieldState::tick's map assert.
            assert_eq!(rt.state().map(), MapId(want));
            let _ = rt.tick(psiv_core::Input::Direction(Direction::Up));
        }
    }

    /// A kept load whose redirected map is not in the pack fails and leaves
    /// `Field_Map_Index_2` and the map as they were. On `GumbiousEntrance`
    /// after Dark Force 2 the redirect names `Gumbious_B2` and writes
    /// `Field_Map_Index_2` = Dezolis, so a write before the load would show;
    /// the pack is the real one with `Gumbious_B2` moved from `maps` to
    /// `skipped` in a copy of its manifest (every other entry a link).
    #[cfg(unix)]
    #[test]
    fn a_failed_kept_load_writes_nothing() {
        let Some(pack) = crate::test_pack::path("manifest.json") else {
            return;
        };
        let dir = psiv_testkit::scratch_dir("kept-load");
        for entry in std::fs::read_dir(&pack).unwrap() {
            let entry = entry.unwrap();
            if entry.file_name() != "manifest.json" {
                std::os::unix::fs::symlink(
                    entry.path().canonicalize().unwrap(),
                    dir.join(entry.file_name()),
                )
                .unwrap();
            }
        }
        let text = std::fs::read_to_string(pack.join("manifest.json")).unwrap();
        let mut manifest: serde_json::Value = serde_json::from_str(&text).unwrap();
        let b2 = 0x164_u16;
        let maps = manifest["maps"].as_array_mut().unwrap();
        maps.retain(|entry| entry["id"].as_u64() != Some(u64::from(b2)));
        manifest["skipped"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({
                "id": b2, "id_hex": "0x164", "reason": "test", "symbol": "Gumbious_B2"
            }));
        std::fs::write(dir.join("manifest.json"), manifest.to_string()).unwrap();
        let data = GameData::load(&dir).expect("the pack without Gumbious_B2");
        let mut rt = Runtime::new(
            data,
            0x160,
            Cell::new(31, 39),
            Direction::Up,
            StepFrames::default(),
        )
        .unwrap();
        rt.game.set(Flag::event(0x9E)).unwrap();
        rt.saved_map_index_2 = 0x1234;
        assert!(matches!(
            rt.refresh_field_after_battle(),
            Err(BridgeError::NotPacked(id)) if id == b2
        ));
        assert_eq!(rt.saved_map_index_2, 0x1234, "Field_Map_Index_2 untouched");
        assert_eq!(rt.map_id(), MapId(0x160));
        assert!(rt.reload_field_after_cutscene().is_err());
        assert_eq!(rt.saved_map_index_2, 0x1234);
    }

    /// The same on the cutscene return's load: a redirected reload emits
    /// `MapChanged` before `FieldReload` (#152), while an unredirected reload
    /// emits only `FieldReload`.
    #[test]
    fn the_cutscene_return_load_follows_the_redirects() {
        for (flag, want) in [(true, RESHEL_1 + 1), (false, RESHEL_1)] {
            let Some(mut rt) = on_reshel(flag) else {
                return;
            };
            rt.scene_event = psiv_core::EventIndex(0x8000);
            rt.scene_returned = Some(0);
            let mut events = Vec::new();
            assert!(rt.begin_cutscene_return(&mut events));
            assert_eq!(rt.map_id(), MapId(want), "Dark Force 2 {flag}");
            let map_changed_pos = events.iter().position(|e| {
                matches!(
                    e,
                    RuntimeEvent::MapChanged {
                        map,
                        trigger: WarpTrigger::NormalGround,
                    } if map.id() == MapId(want)
                )
            });
            let field_reload_pos = events.iter().position(|e| {
                matches!(
                    e,
                    RuntimeEvent::ScenePresentation {
                        op: SceneOp::Presentation(psiv_core::PresentationOp::FieldReload { .. }),
                        ..
                    }
                )
            });
            assert!(
                field_reload_pos.is_some(),
                "expected FieldReload: {events:?}"
            );
            if flag {
                assert!(
                    map_changed_pos.is_some_and(|pos| pos < field_reload_pos.unwrap()),
                    "redirected cutscene return must emit MapChanged before FieldReload: {events:?}"
                );
            } else {
                assert!(
                    map_changed_pos.is_none(),
                    "unredirected cutscene return must not emit MapChanged: {events:?}"
                );
            }
            assert_eq!(rt.state().map(), MapId(want));
            rt.scene_tail = None;
            let _ = rt.tick(psiv_core::Input::Direction(Direction::Up));
        }
    }

    /// `RefreshMap` with `Map_Load_Flags` bit 3 set (`ps4.asm:121767`) keeps
    /// live party formation, NPC active states, and the active scene cast,
    /// as `Cutscene_ZioDefeated`'s Nurvus B4 refresh requires.
    #[test]
    fn refresh_map_bit_3_preserves_live_party_npcs_and_scene_cast_across_zio_defeated() {
        let Some(data) = crate::test_pack::try_game_data("manifest.json") else {
            return;
        };
        let party = [
            Some(psiv_core::CharId(0)),
            Some(psiv_core::CharId(4)),
            Some(psiv_core::CharId(5)),
            Some(psiv_core::CharId(6)),
            Some(psiv_core::CharId(3)),
        ];
        // 1) Direct RefreshMap bit-3 preservation vs clear-bit-3 negative control
        // on TonoeGryzHouse (0x43), which has active NPCs with no map gate hiding slot 0.
        {
            let mut kept = Runtime::new(
                data.clone(),
                0x43,
                Cell::new(0x1E, 0x1F),
                Direction::Up,
                StepFrames::default(),
            )
            .unwrap();
            assert!(kept.map().npcs()[0].active, "NPC 0 starts active on 0x43");
            kept.map.set_npc_active(0, false).unwrap();
            kept.map_load_flags = LOAD_FLAG_REFRESH_KEEP_OBJECTS;
            kept.change_map_refresh(MapId(0x43), Cell::new(0x1E, 0x20), Direction::Down, 0x43, 0)
                .unwrap();
            assert!(
                !kept.map().npcs()[0].active,
                "despawned NPC must stay inactive across bit-3 RefreshMap"
            );
            assert_eq!(
                kept.state().cell(),
                Cell::new(0x1E, 0x1F),
                "leader position must survive bit-3 RefreshMap"
            );

            // Negative control: clearing bit 3 resets NPCs and teleports party to start cell.
            kept.change_map_refresh(
                MapId(0x43),
                Cell::new(0x1E, 0x20),
                Direction::Down,
                0x43,
                LOAD_FLAG_REFRESH_KEEP_OBJECTS,
            )
            .unwrap();
            assert!(
                kept.map().npcs()[0].active,
                "clear bit 3 rebuilds NPCs fresh"
            );
            assert_eq!(kept.state().cell(), Cell::new(0x1E, 0x20));
        }

        // 2) Run Cutscene_ZioDefeated (0x800B) on Nurvus B4 Part 2 (0xD3) with a
        // 5-member party spread in formation through its bit-3 Nurvus refresh.
        let seed = Runtime::new_game(data.clone(), StepFrames::default()).unwrap();
        let mut game = GameState::from_snapshot(&seed.game().snapshot());
        game.set_party(party);
        // Retail state when Cutscene_ZioDefeated runs: Zio has just been fought ($65 set).
        game.set(Flag::event(0x65)).unwrap();
        let mut rt = Runtime::from_save(
            data,
            psiv_core::RetailSave {
                snapshot: game.snapshot(),
                location: psiv_core::RetailLocation {
                    world_index: 0,
                    map_index_2: 0xAC,
                    map_index: 0xD3,
                    char_x: 30 * 16,
                    char_y: 32 * 16,
                },
            },
            StepFrames::default(),
        )
        .unwrap();
        // Spread all 5 party members into a distinct non-stacked corridor formation
        // before Cutscene_ZioDefeated runs its bit-3 Nurvus refresh.
        rt.party.line_up(&rt.map, Direction::Down);
        let formation: Vec<Cell> = rt.members().iter().map(|m| m.cell).collect();
        assert_eq!(formation.len(), 5);
        assert_ne!(
            formation[0], formation[4],
            "party must be spread in formation before refresh"
        );

        assert!(rt.start_event(0x800B));
        let mut checked_nurvus_refresh = false;
        let mut saw_demi_placed = false;
        for _ in 0..20_000 {
            let events = rt.tick(psiv_core::Input::Neutral);
            for event in &events {
                if matches!(
                    event,
                    RuntimeEvent::SceneDialogue { .. } | RuntimeEvent::SceneDialogueResume
                ) {
                    rt.dialogue_closed();
                }
                if let RuntimeEvent::MapChanged { map, .. } = event
                    && map.id() == MapId(0xD3)
                {
                    let after_members: Vec<Cell> = rt.members().iter().map(|m| m.cell).collect();
                    assert_eq!(
                        after_members, formation,
                        "party formation must survive bit-3 RefreshMap"
                    );
                    for (slot, &want) in formation.iter().enumerate() {
                        if slot == 3 {
                            // Demi (slot 3) is repositioned right after LoadMap by PlaceActor.
                            continue;
                        }
                        assert_eq!(
                            rt.scene_party_actor(slot).map(|a| a.cell),
                            Some(want),
                            "scene cast slot {slot} must survive bit-3 RefreshMap"
                        );
                    }
                    checked_nurvus_refresh = true;
                }
            }
            if checked_nurvus_refresh
                && !saw_demi_placed
                && rt
                    .scene_party_actor(3)
                    .map(psiv_core::ScriptedActor::pixel_pos)
                    == Some(psiv_core::PixelPos { x: 0x1E8, y: 0x1C0 })
            {
                saw_demi_placed = true;
                // Confirm the other four characters are still in their formation.
                for (slot, &want) in formation.iter().enumerate() {
                    if slot != 3 {
                        assert_eq!(
                            rt.scene_party_actor(slot).map(|a| a.cell),
                            Some(want),
                            "slot {slot} stays in formation when Demi moves"
                        );
                    }
                }
            }
            if !rt.scene_active() {
                break;
            }
        }
        assert!(checked_nurvus_refresh, "saw Nurvus 0xD3 bit-3 refresh");
        assert!(saw_demi_placed, "saw Demi placed at (0x1E8, 0x1C0)");
        assert!(!rt.scene_active(), "Cutscene_ZioDefeated finished");
    }
}
