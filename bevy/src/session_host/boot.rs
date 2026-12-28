//! Session bootstrap and pack/overlay loading helpers for [`PsivSessionResource`].

use psiv_data::{BattleFiles, GameData, PackOverlay, ValidatedPack};
use psiv_frame::harness::HarnessStepper;
use psiv_frame::presenter::PresentationState;
use psiv_frame::software::{RenderCaches, RenderOptions, Renderer};
use psiv_runtime::{LiveSessionSnapshot, SaveStore, Session};

use super::{BootConfig, HostBattleAssets, PsivSessionResource, collect_effects_error};
use crate::isolation::IsolatedPaths;

struct SessionBootParams<'a> {
    pack: PackOverlay,
    validated: Option<ValidatedPack>,
    save_store: Option<SaveStore>,
    slot: Option<usize>,
    live_snapshot: Option<&'a LiveSessionSnapshot>,
    start_at_title: bool,
    enable_battles: bool,
    mount_battle_stage: bool,
    stepper: Option<&'a HarnessStepper>,
}

impl PsivSessionResource {
    /// Builds the resource over validated isolated paths without touching any
    /// repository or ambient user directories.
    ///
    /// # Errors
    ///
    /// Returns an error if pack loading, renderer loading, render cache setup,
    /// battle loading, presentation manifest loading, or session boot fails.
    pub fn load(config: &BootConfig, paths: &IsolatedPaths) -> Result<Self, String> {
        Self::load_with_slot(config, paths, None, None)
    }

    /// Builds the resource over a composed [`PackOverlay`] (reusing any
    /// already-validated pack records), wiring active mod scenes and total
    /// conversion entry overrides onto the session.
    ///
    /// # Errors
    ///
    /// Returns an error if overlay record loading, renderer/cache setup,
    /// presentation manifest loading, or session boot fails.
    pub(crate) fn load_overlay(
        config: &BootConfig,
        paths: &IsolatedPaths,
        pack: PackOverlay,
        validated: Option<ValidatedPack>,
    ) -> Result<Self, String> {
        Self::load_inner(config, paths, pack, validated, None, None)
    }

    /// Builds the resource for the single-window desktop launcher over an
    /// already-resolved [`PackOverlay`] and optional [`SaveStore`].
    ///
    /// # Errors
    ///
    /// Returns an error if overlay record loading, renderer/cache setup,
    /// presentation manifest loading, or session boot fails.
    pub(crate) fn load_desktop_overlay(
        pack: PackOverlay,
        validated: Option<ValidatedPack>,
        save_store: Option<SaveStore>,
        start_at_title: bool,
    ) -> Result<Self, String> {
        Self::load_shared(SessionBootParams {
            pack,
            validated,
            save_store,
            slot: None,
            live_snapshot: None,
            start_at_title,
            enable_battles: true,
            mount_battle_stage: true,
            stepper: None,
        })
    }

    /// Rebuilds the desktop launcher session from an in-memory live snapshot
    /// (`SRAM` + `ModState`) during `--dev` hot reload while preserving the
    /// active party, field/camp state, and mod-namespaced progress.
    pub(crate) fn load_desktop_overlay_from_snapshot(
        pack: PackOverlay,
        validated: Option<ValidatedPack>,
        save_store: Option<SaveStore>,
        live_snapshot: &LiveSessionSnapshot,
    ) -> Result<Self, String> {
        Self::load_shared(SessionBootParams {
            pack,
            validated,
            save_store,
            slot: None,
            live_snapshot: Some(live_snapshot),
            start_at_title: false,
            enable_battles: true,
            mount_battle_stage: true,
            stepper: None,
        })
    }

    pub(crate) fn load_with_slot(
        config: &BootConfig,
        paths: &IsolatedPaths,
        slot: Option<usize>,
        stepper: Option<&HarnessStepper>,
    ) -> Result<Self, String> {
        let pack = PackOverlay::base(paths.pack_dir());
        Self::load_inner(config, paths, pack, None, slot, stepper)
    }

    fn load_inner(
        config: &BootConfig,
        paths: &IsolatedPaths,
        pack: PackOverlay,
        validated: Option<ValidatedPack>,
        slot: Option<usize>,
        stepper: Option<&HarnessStepper>,
    ) -> Result<Self, String> {
        let save_store = config
            .attach_save_store
            .then(|| SaveStore::new(paths.save_dir()));
        Self::load_shared(SessionBootParams {
            pack,
            validated,
            save_store,
            slot,
            live_snapshot: None,
            start_at_title: config.start_at_title,
            enable_battles: config.enable_battles,
            mount_battle_stage: config.mount_battle_stage,
            stepper,
        })
    }

    fn load_shared(params: SessionBootParams<'_>) -> Result<Self, String> {
        let SessionBootParams {
            pack,
            validated,
            save_store,
            slot,
            live_snapshot,
            start_at_title,
            enable_battles,
            mount_battle_stage,
            stepper,
        } = params;
        let (data, validated_battles) = match validated {
            Some(v) => (v.game_data, v.battle_files),
            None => (
                GameData::load_overlay(&pack).map_err(|e| format!("GameData::load failed: {e}"))?,
                None,
            ),
        };
        let renderer = Box::new(
            Renderer::load(&data, &pack).map_err(|e| format!("Renderer::load failed: {e}"))?,
        );
        let caches = Box::new(
            RenderCaches::load(&data, &pack)
                .map_err(|e| format!("RenderCaches::load failed: {e}"))?,
        );
        let mut start = Session::start(data);
        if enable_battles {
            let battles = match validated_battles {
                Some(b) => b,
                None => BattleFiles::load_overlay(&pack)
                    .map_err(|e| format!("BattleFiles::load failed: {e}"))?,
            };
            start = start.with_battles(battles);
        }
        if let Some(store) = save_store {
            start = start.with_saves(store);
        }
        if !pack.mod_scenes().is_empty() {
            start = start.with_mod_scenes(pack.mod_scenes().clone());
        }
        if !pack.compiled_rules().is_empty() {
            start = start.with_mod_rules(pack.compiled_rules().clone());
        }
        start = start
            .with_entry_override(pack.entry_override())
            .with_suppress_retail_triggers(pack.suppress_retail_triggers());
        if let Some(stepper) = stepper {
            start =
                start.with_scene_dialogue_autoclose(stepper.selectors().scene_dialogue_autoclose());
        }
        let session = Box::new(if let Some(snapshot) = live_snapshot {
            start
                .from_live_snapshot(snapshot)
                .map_err(|err| format!("could not preserve live state: {err}"))?
        } else if let Some(slot) = slot {
            start.continue_slot(slot)?
        } else if start_at_title {
            start.power_on()?
        } else {
            start.field()?
        });
        let mut presenter = Box::new(PresentationState::default());
        let manifest_errors = presenter.configure_manifest(&pack);
        if !manifest_errors.is_empty() {
            return Err(format!(
                "PresentationState::configure_manifest failed: {}",
                manifest_errors.join("; ")
            ));
        }
        let battle_stage_mounted = enable_battles && mount_battle_stage;
        if battle_stage_mounted {
            let stage =
                psiv_frame::battle::stage::Stage::load(&pack, session.runtime().dialogue_pack())
                    .map_err(|e| format!("Stage::load failed: {e}"))?;
            presenter.set_stage(stage);
        }
        let boot_effects = presenter.enter_field(&session);
        let last_camera_target = boot_effects.camera_target;
        let battle_assets = HostBattleAssets::new(pack.clone());
        let latched_step_error = collect_effects_error(&boot_effects, battle_stage_mounted);
        Ok(Self {
            session,
            renderer: Some(renderer),
            caches: Some(caches),
            pack,
            battle_assets,
            battle_stage_mounted,
            presenter,
            render_options: RenderOptions::default(),
            last_effects: Some(boot_effects),
            audio_queue: None,
            last_camera_target,
            pending_title_teardown: false,
            steps: 0,
            render_uploads: 0,
            cache_invalidations: 0,
            caches_warm: false,
            defer_upload: false,
            frame_dirty: true,
            last_rendered_frame: None,
            last_render_error: None,
            latched_step_error,
        })
    }
}
