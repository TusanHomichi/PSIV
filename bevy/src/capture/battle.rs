//! An explicit save-start recording for debug battle captures. Schedule
//! labels name the next input tick. A shot at T sees T−1 completed steps.

use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    sync::Arc,
};

use bevy::prelude::{ButtonInput, KeyCode};
use psiv_frame::harness::{
    DEFAULT_EVENT_FRAME, DebugVar, LaunchSelectors, observed_battle_menu, observed_debug_state,
};
use psiv_runtime::{BattleStart, Pad, tape::Tape};
use same_file::Handle;
use serde::Serialize;

use super::{CapturePlan, CaptureReceipt, runner};
use crate::{
    isolation::{MountedPack, paths_overlap, read_bounded_input, sha256_hex},
    session_host::PsivSessionResource,
};

const INPUT: &str = "--battle-tape";
const MAX_TICKS: usize = 30_000;

#[derive(Clone, Debug)]
pub(super) struct BattleTape {
    path: PathBuf,
    file: Arc<Handle>,
    sha256: String,
    entry: Entry,
    pads: Vec<u8>,
}

/// Keep the direct-encounter receipt unchanged. An event battle is indexed
/// in a different table, and the scene must drive its normal entrance.
#[derive(Clone, Copy, Debug, Serialize)]
#[serde(untagged)]
enum Entry {
    Encounter { formation: u16 },
    Scene { event: u16, event_battle: u16 },
}

impl Entry {
    fn parse(selectors: &LaunchSelectors) -> Result<Self, String> {
        let scene = selectors.present(DebugVar::Event);
        for key in DebugVar::ALL {
            let allowed = match key {
                DebugVar::ShotSchedule | DebugVar::LoadSlot => true,
                DebugVar::Battle => !scene,
                DebugVar::Event | DebugVar::AutocloseScene => scene,
                _ => false,
            };
            if !allowed && selectors.present(key) {
                return Err(format!("{INPUT} conflicts with {}", key.name()));
            }
        }
        if scene {
            // Event_IgglanovaBattle ($0722D2) requests StartBattle(0).
            let Some(event @ 0x6B) = selectors.hex_u16(DebugVar::Event) else {
                return Err("battle tape only supports PSIV_DEBUG_EVENT=0x6B".into());
            };
            if !selectors.is_one(DebugVar::AutocloseScene) {
                return Err("battle event requires PSIV_DEBUG_AUTOCLOSE_SCENE=1".into());
            }
            return Ok(Self::Scene {
                event,
                event_battle: 0,
            });
        }
        let formation = selectors
            .hex_u16(DebugVar::Battle)
            .ok_or("battle tape requires a hexadecimal PSIV_DEBUG_BATTLE")?;
        if matches!(formation, 0x88 | 0x89) {
            return Err("battle tape needs a live formation, not a probe fixture".into());
        }
        Ok(Self::Encounter { formation })
    }

    fn require_live(self, host: &PsivSessionResource, tick: u64) -> Result<(), String> {
        let expected = match self {
            Self::Encounter { formation } => BattleStart::Encounter(formation),
            Self::Scene { event_battle, .. } => BattleStart::EventBattle(event_battle),
        };
        let session = host.session();
        if !host.presenter().battle_active()
            || session.runtime().battle_roster().is_none()
            || session.battle_identity().map(|battle| battle.start) != Some(expected)
        {
            return Err(format!(
                "expected live {expected:?} at completed tick {tick}"
            ));
        }
        Ok(())
    }
}

impl CapturePlan {
    /// Validate a scheduled battle recording without staging a save.
    ///
    /// # Errors
    ///
    /// Refuses a conflicting fixture, unmatched save, untrusted path, invalid
    /// tape, or schedule that cannot account for every recorded frame.
    pub fn prepare_battle<F>(receipt: &Path, path: &Path, env: F) -> Result<Self, String>
    where
        F: FnMut(&str) -> Option<OsString>,
    {
        let mut plan = Self::prepare(receipt, env)?;
        plan.battle = Some(BattleTape::prepare(&plan, path)?);
        Ok(plan)
    }
}

/// Render scheduled battle observations with ordinary keyboard bindings.
///
/// # Errors
///
/// See [CapturePlan::prepare_battle]. A mismatched pad, failed battle boot
/// or changed input aborts the run before publication of the receipt.
pub fn run_battle_capture_from_env(receipt: &Path, path: &Path) -> Result<CaptureReceipt, String> {
    let plan = CapturePlan::prepare_battle(receipt, path, |key| std::env::var_os(key))?;
    runner::execute_gpu_capture(&plan)
}

fn read_tape(pack: &MountedPack, canonical: &Path, file: &Handle) -> Result<Vec<u8>, String> {
    let current = pack.validate_existing_regular_file(canonical, INPUT, "mounted pack")?;
    if current != canonical || Handle::from_path(&current).map_err(|e| e.to_string())? != *file {
        return Err(format!("{INPUT} changed identity"));
    }
    read_bounded_input(canonical, INPUT, 1024 * 1024)
}

impl BattleTape {
    fn prepare(plan: &CapturePlan, path: &Path) -> Result<Self, String> {
        let seed = plan
            .seed
            .as_ref()
            .ok_or("battle tape requires a source save and slot")?;
        let entry = Entry::parse(&plan.selectors)?;
        if plan
            .entries
            .iter()
            .any(|e| e.tick <= DEFAULT_EVENT_FRAME || e.state.is_none())
        {
            return Err(format!(
                "each battle shot needs a state and a tick after {DEFAULT_EVENT_FRAME}"
            ));
        }
        let normalized: PathBuf = path.components().collect();
        if !path.is_absolute() || normalized.as_os_str() != path.as_os_str() {
            return Err(format!("{INPUT} must name an absolute, normalized path"));
        }
        let canonical = plan
            .mounted
            .validate_existing_regular_file(path, INPUT, "mounted pack")?;
        if paths_overlap(&canonical, &plan.receipt_parent) {
            return Err(format!("{INPUT} must be outside capture output"));
        }
        let file = Arc::new(Handle::from_path(&canonical).map_err(|e| e.to_string())?);
        let bytes = read_tape(&plan.mounted, &canonical, &file)?;
        let text = std::str::from_utf8(&bytes).map_err(|err| err.to_string())?;
        let info = Tape::metadata(text).map_err(|e| e.to_string())?;
        seed.verify_tape_start(&info.start)?;
        if info.frames > MAX_TICKS || info.frames as u64 != plan.max_tick - 1 {
            return Err(format!(
                "{INPUT} must end immediately before the final shot and contain at most {MAX_TICKS} ticks"
            ));
        }
        let pads = Tape::parse(text).map_err(|e| e.to_string())?.pads;
        if pads[..DEFAULT_EVENT_FRAME as usize].iter().any(|&v| v != 0)
            || pads.iter().all(|&v| v == 0)
        {
            return Err(format!(
                "{INPUT} must first press a button after tick {DEFAULT_EVENT_FRAME}"
            ));
        }
        Ok(Self {
            path: canonical,
            file,
            sha256: sha256_hex(&bytes),
            entry,
            pads,
        })
    }

    pub fn verify(&self, pack: &MountedPack) -> Result<(), String> {
        if sha256_hex(&read_tape(pack, &self.path, &self.file)?) != self.sha256 {
            return Err(format!("{INPUT} changed during capture"));
        }
        Ok(())
    }

    pub fn feed(&self, tick: u64, keys: &mut ButtonInput<KeyCode>) -> Pad {
        let pad = Pad::from_bits(self.pads[(tick - 1) as usize]);
        keys.reset_all();
        for key in crate::keymap::keys_for_pad(pad) {
            keys.press(key);
        }
        pad
    }

    /// A direct encounter starts at the debug hook and can later return
    /// to the field. The Academy scene spends several ticks loading before
    /// there is a battle. Never let a recorded input drive the scene itself.
    pub fn check_step(&self, host: &PsivSessionResource, tick: u64) -> Result<(), String> {
        let check = match self.entry {
            Entry::Encounter { .. } => tick == DEFAULT_EVENT_FRAME,
            Entry::Scene { .. } => self.pads.get(tick as usize).is_some_and(|&next| next != 0),
        };
        if check {
            self.entry.require_live(host, tick)?;
        }
        Ok(())
    }

    pub fn state(&self, host: &PsivSessionResource, tick: u64) -> Result<String, String> {
        let session = host.session();
        let presenter = host.presenter();
        if presenter.tick().checked_add(1) != Some(tick) {
            return Err(format!("battle state is out of sync at tick {tick}"));
        }
        if matches!(self.entry, Entry::Scene { .. }) {
            self.entry.require_live(host, presenter.tick())?;
        }
        let state = observed_debug_state(session, presenter)
            .ok_or_else(|| format!("missing gameplay state before tick {tick}"))?;
        let battle = observed_battle_menu(session, presenter, None);
        let mut json = serde_json::to_string_pretty(&serde_json::json!({
            "tick": tick,
            "completed": presenter.tick(),
            "pad": self.pads[(tick - 2) as usize],
            "state": state,
            "battle": battle,
            // A round can already have been resolved in the roster while
            // the stage is still showing an earlier death or birth.
            "visible_enemies": presenter.stage().enemies()
                .filter(|enemy| enemy.visible)
                .map(|enemy| enemy.fighter.get())
                .collect::<Vec<_>>(),
        }))
        .map_err(|err| err.to_string())?;
        json.push('\n');
        Ok(json)
    }

    pub fn receipt(&self, plan: &CapturePlan, capture: &CaptureReceipt) -> Result<Vec<u8>, String> {
        self.verify(&plan.mounted)?;
        // A debug recording has a distinct schema. A plain certification
        // reader must refuse it even if the inner save field is removed.
        #[derive(Serialize)]
        struct Recording<'a> {
            #[serde(flatten)]
            entry: Entry,
            tape_sha256: &'a str,
            pack_sha256: &'a str,
            frames: usize,
            capture: &'a CaptureReceipt,
        }
        runner::serialize_receipt(
            &plan.receipt_path,
            &Recording {
                entry: self.entry,
                tape_sha256: &self.sha256,
                pack_sha256: plan.mounted.sha256(),
                frames: self.pads.len(),
                capture,
            },
        )
    }
}
