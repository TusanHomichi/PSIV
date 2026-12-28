//! Shared launch and fixture boot precedence over [`psiv_runtime::Session`].
//!
//! Resolves the exact startup order shared by native hosts:
//! 1. `PSIV_DEBUG_CAMP` (`1` or `telepipe*`) runtime fixture (fatal on error).
//! 2. `PSIV_DEBUG_ENCOUNTER_ENTRY` runtime fixture (fatal on error).
//! 3. `PSIV_DEBUG_EVENT` matching `psiv_runtime::scene_fixture` (falls through
//!    when unparsed, absent, or refused).
//! 4. `PSIV_LOAD_SLOT` / `--psiv-load-slot=` continuation (refused when no
//!    [`SaveStore`] was supplied; falls through with a typed [`SlotBootIssue`]).
//! 5. Standard `Session::start`: `power_on()` unless [`LaunchSelectors::title_bypassed`],
//!    else `field()`.
//! 6. Post-boot `debug_mount_vehicle` when [`LaunchSelectors::debug_vehicle_index`]
//!    selects a vehicle (`1..=3`) (fatal on error).

use std::collections::BTreeMap;
use std::fmt;

use psiv_core::{BattleRngMode, StepFrames};
use psiv_data::{DataSceneProgram, GameData};
use psiv_runtime::{BootSessionConfig, SaveStore, Session};

use super::InputProbeError;
use super::selectors::{CampFixture, DebugVar, LaunchSelectors, RequestedSaveSlot};

/// Non-selector host inputs for [`boot_session`].
///
/// The selector-derived switches (`title_autostart`, `scene_dialogue_autoclose`)
/// are always computed from [`LaunchSelectors`] so a host cannot drift from
/// the shared selector precedence.
#[derive(Clone, Debug, Default)]
pub struct BootOptions<'a> {
    pub store: Option<&'a SaveStore>,
    pub mod_scenes: Option<&'a BTreeMap<u16, DataSceneProgram>>,
    pub mod_rules: Option<&'a psiv_data::mods::CompiledRules>,
    pub entry_override: Option<(u16, u16)>,
    pub battle_rng: BattleRngMode,
    pub step_frames: StepFrames,
}

impl<'a> BootOptions<'a> {
    /// Combines these host options with the selector-derived switches into a
    /// [`BootSessionConfig`] for [`Session::start`].
    #[must_use]
    pub fn session_config(&self, selectors: &LaunchSelectors) -> BootSessionConfig<'a> {
        BootSessionConfig {
            store: self.store,
            mod_scenes: self.mod_scenes,
            mod_rules: self.mod_rules,
            entry_override: self.entry_override,
            battle_rng: self.battle_rng,
            step_frames: self.step_frames,
            title_autostart: selectors.title_autostart(),
            scene_dialogue_autoclose: selectors.scene_dialogue_autoclose(),
        }
    }
}

/// Which boot precedence tier constructed the [`Session`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BootSource {
    /// Tier 1: `PSIV_DEBUG_CAMP` runtime fixture.
    CampFixture(CampFixture),
    /// Tier 2: `PSIV_DEBUG_ENCOUNTER_ENTRY` runtime fixture.
    EncounterEntryFixture,
    /// Tier 3: `PSIV_DEBUG_EVENT` matched `psiv_runtime::scene_fixture`.
    SceneFixture(u16),
    /// Tier 4: `PSIV_LOAD_SLOT` / `--psiv-load-slot=` loaded zero-based slot `0..=2`.
    LoadedSlot(usize),
    /// Tier 5: normal retail power-on at the title screen (`!title_bypassed`).
    Title,
    /// Tier 5: direct field start (`title_bypassed`).
    Field,
}

/// Non-fatal slot-boot diagnostic reported when Tier 4 did not load a slot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SlotBootIssue {
    /// `PSIV_LOAD_SLOT` or `--psiv-load-slot=` held a Unicode value outside `1..=3`.
    InvalidSelector(String),
    /// A valid slot (`0..=2`) was requested, but no [`SaveStore`] was configured.
    NoSaveDirectory { slot: usize },
    /// A valid slot (`0..=2`) failed to load; boot fell back to Tier 5.
    LoadFailed { slot: usize, error: String },
}

/// Successful result of [`boot_session`].
pub struct BootOutcome {
    pub session: Session,
    pub source: BootSource,
    pub slot_issue: Option<SlotBootIssue>,
    pub mounted_vehicle: Option<u16>,
}

/// Fatal failure from [`boot_session`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BootError {
    /// Tier 1 camp fixture failed to construct.
    CampFixture(String),
    /// Tier 2 encounter-entry fixture failed to construct.
    EncounterEntryFixture(String),
    /// Tier 5 `Start::power_on` or `Start::field` failed.
    Start(String),
    /// Tier 6 `Session::debug_mount_vehicle` failed.
    VehicleMount { index: u16, error: String },
    /// Host input probe conflicts with the other launch selectors.
    InputProbe(InputProbeError),
}

impl fmt::Display for BootError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CampFixture(error) => write!(formatter, "debug scene runtime failed: {error}"),
            Self::EncounterEntryFixture(error) => {
                write!(formatter, "debug encounter fixture failed: {error}")
            }
            Self::Start(error) => write!(formatter, "runtime failed to start: {error}"),
            Self::VehicleMount { index, error } => {
                write!(formatter, "debug vehicle selector {index} failed: {error}")
            }
            Self::InputProbe(conflict) => {
                write!(formatter, "input probe refused: {conflict}")
            }
        }
    }
}

impl std::error::Error for BootError {}

/// Boots a [`Session`] according to the shared selector and fixture precedence.
pub fn boot_session(
    data: GameData,
    selectors: &LaunchSelectors,
    options: &BootOptions<'_>,
) -> Result<BootOutcome, BootError> {
    if let Err(conflict) = selectors.input_probe() {
        return Err(BootError::InputProbe(conflict));
    }
    let config = options.session_config(selectors);
    let (mut session, source, slot_issue) = boot_core_session(data, selectors, &config)?;
    let mounted_vehicle = match selectors.debug_vehicle_index() {
        Some(index) => {
            session
                .debug_mount_vehicle(index)
                .map_err(|error| BootError::VehicleMount {
                    index,
                    error: error.to_string(),
                })?;
            Some(index)
        }
        None => None,
    };
    Ok(BootOutcome {
        session,
        source,
        slot_issue,
        mounted_vehicle,
    })
}

fn boot_core_session(
    data: GameData,
    selectors: &LaunchSelectors,
    config: &BootSessionConfig<'_>,
) -> Result<(Session, BootSource, Option<SlotBootIssue>), BootError> {
    if let Some(camp) = selectors.camp_fixture() {
        let built = if camp.is_telepipe() {
            psiv_runtime::camp_travel_fixture(data, config.step_frames)
        } else {
            psiv_runtime::camp_fixture(data, config.step_frames)
        };
        let session = built.map_err(BootError::CampFixture)?;
        return Ok((
            config.apply_to_fixture(session),
            BootSource::CampFixture(camp),
            None,
        ));
    }

    if selectors.present(DebugVar::EncounterEntry) {
        let session = psiv_runtime::encounter_entry_fixture(data, config.step_frames)
            .map_err(BootError::EncounterEntryFixture)?;
        return Ok((
            config.apply_to_fixture(session),
            BootSource::EncounterEntryFixture,
            None,
        ));
    }

    if let Some(event) = selectors.hex_u16(DebugVar::Event)
        && let Some(Ok(session)) =
            psiv_runtime::scene_fixture(data.clone(), event, config.step_frames)
    {
        return Ok((
            config.apply_to_fixture(session),
            BootSource::SceneFixture(event),
            None,
        ));
    }

    let slot_issue = match selectors.requested_save_slot() {
        RequestedSaveSlot::Unset => None,
        RequestedSaveSlot::Invalid(raw) => Some(SlotBootIssue::InvalidSelector(raw.to_owned())),
        RequestedSaveSlot::Slot(slot) => {
            if config.store.is_none() {
                Some(SlotBootIssue::NoSaveDirectory { slot })
            } else {
                match Session::start(data.clone())
                    .with_config(config)
                    .continue_slot(slot)
                {
                    Ok(session) => {
                        return Ok((session, BootSource::LoadedSlot(slot), None));
                    }
                    Err(error) => Some(SlotBootIssue::LoadFailed { slot, error }),
                }
            }
        }
    };

    if selectors.present(DebugVar::HouseAnswer) {
        return Err(BootError::InputProbe(InputProbeError::House(
            "requires a successfully loaded save",
        )));
    }

    let start = Session::start(data).with_config(config);
    if !selectors.title_bypassed() {
        let session = start.power_on().map_err(BootError::Start)?;
        Ok((session, BootSource::Title, slot_issue))
    } else {
        let session = start.field().map_err(BootError::Start)?;
        Ok((session, BootSource::Field, slot_issue))
    }
}
