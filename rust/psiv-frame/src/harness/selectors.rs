//! Pure debug selector snapshot and launch-argument parsing.
//!
//! Captures the `PSIV_DEBUG_*` variables, `PSIV_LOAD_SLOT`, `PSIV_NATIVE_TAPE`,
//! and the `--psiv-debug-battle=` / `--psiv-load-slot=` command-line arguments
//! from explicit inputs rather than process globals. Each raw predicate keeps
//! the exact environment semantics the shell relied on: [`LaunchSelectors::present`]
//! matches `var_os(..).is_some()`, [`LaunchSelectors::value`] matches
//! `var(..).ok()` (a non-Unicode value answers `None`), and
//! [`LaunchSelectors::is_one`] matches `Some("1")`.

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::path::Path;

use psiv_runtime::Button;

/// Command-line prefix selecting a debug battle formation.
pub const BATTLE_ARGUMENT: &str = "--psiv-debug-battle=";

/// Command-line prefix selecting a visible save slot (`1..=3`).
pub const LOAD_SLOT_ARGUMENT: &str = "--psiv-load-slot=";

pub use psiv_data::capture::DEFAULT_EVENT_FRAME;

/// Default capture tick for `PSIV_DEBUG_SHOT_FRAME`.
pub const DEFAULT_SINGLE_SHOT_FRAME: u64 = 180;

/// Default formation for `PSIV_DEBUG_BATTLE_FORMATION` (`$008A`).
pub const DEFAULT_BATTLE_FORMATION: u16 = 0x008A;

/// First shell tick of the opening input probe's ordinary Up hold (inclusive).
pub const OPENING_UP_FIRST_TICK: u64 = 3344;

/// Shell tick the opening input probe releases Up (exclusive).
pub const OPENING_UP_RELEASE_TICK: u64 = 3352;

/// A selector variable read by a native host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DebugVar {
    AutocloseScene,
    Battle,
    BattleFormation,
    BattleMap,
    BattlePhase,
    BattleWindow,
    Camp,
    EncounterEntry,
    Event,
    EventFrame,
    Input,
    LoadSlot,
    NativeTape,
    OpeningInput,
    RetailPace,
    Route,
    SceneTicks,
    Shop,
    Shot,
    ShotFrame,
    ShotLast,
    ShotSchedule,
    State,
    TitleAutostart,
    TitleShot,
    Tone,
    Track,
    Vehicle,
    VehicleBattle,
    VehicleIndex,
}

impl DebugVar {
    /// Every variable, in declaration order: the snapshot's index.
    pub const ALL: [DebugVar; 30] = [
        DebugVar::AutocloseScene,
        DebugVar::Battle,
        DebugVar::BattleFormation,
        DebugVar::BattleMap,
        DebugVar::BattlePhase,
        DebugVar::BattleWindow,
        DebugVar::Camp,
        DebugVar::EncounterEntry,
        DebugVar::Event,
        DebugVar::EventFrame,
        DebugVar::Input,
        DebugVar::LoadSlot,
        DebugVar::NativeTape,
        DebugVar::OpeningInput,
        DebugVar::RetailPace,
        DebugVar::Route,
        DebugVar::SceneTicks,
        DebugVar::Shop,
        DebugVar::Shot,
        DebugVar::ShotFrame,
        DebugVar::ShotLast,
        DebugVar::ShotSchedule,
        DebugVar::State,
        DebugVar::TitleAutostart,
        DebugVar::TitleShot,
        DebugVar::Tone,
        DebugVar::Track,
        DebugVar::Vehicle,
        DebugVar::VehicleBattle,
        DebugVar::VehicleIndex,
    ];

    /// The environment variable's name.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            DebugVar::AutocloseScene => "PSIV_DEBUG_AUTOCLOSE_SCENE",
            DebugVar::Battle => "PSIV_DEBUG_BATTLE",
            DebugVar::BattleFormation => "PSIV_DEBUG_BATTLE_FORMATION",
            DebugVar::BattleMap => "PSIV_DEBUG_BATTLE_MAP",
            DebugVar::BattlePhase => "PSIV_DEBUG_BATTLE_PHASE",
            DebugVar::BattleWindow => "PSIV_DEBUG_BATTLE_WINDOW",
            DebugVar::Camp => "PSIV_DEBUG_CAMP",
            DebugVar::EncounterEntry => "PSIV_DEBUG_ENCOUNTER_ENTRY",
            DebugVar::Event => "PSIV_DEBUG_EVENT",
            DebugVar::EventFrame => "PSIV_DEBUG_EVENT_FRAME",
            DebugVar::Input => "PSIV_DEBUG_INPUT",
            DebugVar::LoadSlot => "PSIV_LOAD_SLOT",
            DebugVar::NativeTape => "PSIV_NATIVE_TAPE",
            DebugVar::OpeningInput => "PSIV_DEBUG_OPENING_INPUT",
            DebugVar::RetailPace => "PSIV_DEBUG_RETAIL_PACE",
            DebugVar::Route => "PSIV_DEBUG_ROUTE",
            DebugVar::SceneTicks => "PSIV_DEBUG_SCENE_TICKS",
            DebugVar::Shop => "PSIV_DEBUG_SHOP",
            DebugVar::Shot => "PSIV_DEBUG_SHOT",
            DebugVar::ShotFrame => "PSIV_DEBUG_SHOT_FRAME",
            DebugVar::ShotLast => "PSIV_DEBUG_SHOT_LAST",
            DebugVar::ShotSchedule => "PSIV_DEBUG_SHOT_SCHEDULE",
            DebugVar::State => "PSIV_DEBUG_STATE",
            DebugVar::TitleAutostart => "PSIV_DEBUG_TITLE_AUTOSTART",
            DebugVar::TitleShot => "PSIV_DEBUG_TITLE_SHOT",
            DebugVar::Tone => "PSIV_DEBUG_TONE",
            DebugVar::Track => "PSIV_DEBUG_TRACK",
            DebugVar::Vehicle => "PSIV_DEBUG_VEHICLE",
            DebugVar::VehicleBattle => "PSIV_DEBUG_VEHICLE_BATTLE",
            DebugVar::VehicleIndex => "PSIV_DEBUG_VEHICLE_INDEX",
        }
    }
}

/// Camp debug fixture selected by `PSIV_DEBUG_CAMP`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CampFixture {
    /// `PSIV_DEBUG_CAMP=1`: tape 22's camp root.
    Root,
    /// `PSIV_DEBUG_CAMP=telepipe`: tape 36's TELEPIPE town list (#128).
    Telepipe,
    /// `PSIV_DEBUG_CAMP=telepipe-message`: TELEPIPE town list to MILE's teleport message.
    TelepipeMessage,
    /// `PSIV_DEBUG_CAMP=telepipe-close`: acknowledges MILE's teleport message (frame 8355).
    TelepipeClose,
}

impl CampFixture {
    /// Whether the camp fixture is tape 36's TELEPIPE town list (or further).
    #[must_use]
    pub const fn is_telepipe(self) -> bool {
        !matches!(self, Self::Root)
    }

    /// Whether the fixture continues to tape 36's teleport message.
    #[must_use]
    pub const fn opens_telepipe_message(self) -> bool {
        matches!(self, Self::TelepipeMessage | Self::TelepipeClose)
    }

    /// Whether the fixture acknowledges the teleport message.
    #[must_use]
    pub const fn acknowledges_telepipe_message(self) -> bool {
        matches!(self, Self::TelepipeClose)
    }
}

/// Resolved `PSIV_LOAD_SLOT` / `--psiv-load-slot=` selector.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestedSaveSlot<'a> {
    /// Neither selector supplied a Unicode value.
    Unset,
    /// Valid zero-based slot index (`0..=2`), converted from visible slot `1..=3`.
    Slot(usize),
    /// A Unicode value was supplied, but it is not `1`, `2`, or `3`.
    Invalid(&'a str),
}

impl RequestedSaveSlot<'_> {
    /// Zero-based slot index when the selector named a valid visible slot `1..=3`.
    #[must_use]
    pub const fn slot(&self) -> Option<usize> {
        match self {
            Self::Slot(slot) => Some(*slot),
            Self::Unset | Self::Invalid(_) => None,
        }
    }
}

/// Opt-in synthetic input probe for the opening's return to first control.
///
/// The host supplies the ordinary press and release on shell ticks
/// 3344 and 3352. The former script's press at 3300 landed during the
/// auto-acknowledged opening, before the field accepted movement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpeningInputProbe {
    /// Hold ordinary [`Button::Up`] on shell ticks `3344..3352`.
    Up,
}

impl OpeningInputProbe {
    /// Button held on shell tick `tick`, if the probe window covers it.
    #[must_use]
    pub fn button_at(self, tick: u64) -> Option<Button> {
        match self {
            Self::Up => (OPENING_UP_FIRST_TICK..OPENING_UP_RELEASE_TICK)
                .contains(&tick)
                .then_some(Button::Up),
        }
    }

    /// One host input change (button, pressed) before this simulation tick.
    /// The host must sample its normal input path after delivering the edge.
    #[must_use]
    pub fn edge_at(self, tick: u64) -> Option<(Button, bool)> {
        let before = self.button_at(tick.saturating_sub(1));
        match (before, self.button_at(tick)) {
            (None, Some(button)) => Some((button, true)),
            (Some(button), None) => Some((button, false)),
            _ => None,
        }
    }
}

/// Why the opt-in opening input probe was refused under the current selectors.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OpeningInputConflict {
    /// `PSIV_DEBUG_OPENING_INPUT` held a value other than `1` or `up`.
    InvalidValue(String),
    /// A startup selector bypasses or replaces the retail title/opening.
    Startup,
    /// `PSIV_DEBUG_TITLE_AUTOSTART=1` is required so the title reaches START.
    TitleAutostartRequired,
    /// `PSIV_DEBUG_AUTOCLOSE_SCENE=1` is required so the opening reaches first control.
    DialogueAutocloseRequired,
    /// `PSIV_DEBUG_RETAIL_PACE=1` injects its own synthetic Speak edges.
    RetailPace,
}

impl fmt::Display for OpeningInputConflict {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidValue(value) => write!(
                formatter,
                "PSIV_DEBUG_OPENING_INPUT must be `1` or `up`, got {value:?}"
            ),
            Self::Startup => write!(
                formatter,
                "opening input probe needs the retail title/opening path without a save slot, fixture, or title-bypassing capture selector"
            ),
            Self::TitleAutostartRequired => {
                write!(
                    formatter,
                    "PSIV_DEBUG_OPENING_INPUT requires PSIV_DEBUG_TITLE_AUTOSTART=1"
                )
            }
            Self::DialogueAutocloseRequired => write!(
                formatter,
                "PSIV_DEBUG_OPENING_INPUT requires PSIV_DEBUG_AUTOCLOSE_SCENE=1"
            ),
            Self::RetailPace => write!(
                formatter,
                "PSIV_DEBUG_OPENING_INPUT conflicts with PSIV_DEBUG_RETAIL_PACE=1"
            ),
        }
    }
}

impl std::error::Error for OpeningInputConflict {}

/// Snapshot of launch selectors and arguments supplied to a host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchSelectors {
    vars: [Option<OsString>; DebugVar::ALL.len()],
    battle_argument: Option<String>,
    load_slot_argument: Option<String>,
}

impl Default for LaunchSelectors {
    fn default() -> Self {
        Self {
            vars: [const { None }; DebugVar::ALL.len()],
            battle_argument: None,
            load_slot_argument: None,
        }
    }
}

impl LaunchSelectors {
    /// Builds a selector snapshot from explicit environment and argument inputs.
    #[must_use]
    pub fn from_lookup<F, I>(mut lookup: F, arguments: I) -> Self
    where
        F: FnMut(&str) -> Option<OsString>,
        I: IntoIterator<Item = OsString>,
    {
        let arguments: Vec<OsString> = arguments.into_iter().collect();
        let argument = |prefix: &str| {
            arguments
                .iter()
                .filter_map(|argument| argument.to_str())
                .find_map(|argument| argument.strip_prefix(prefix).map(str::to_owned))
        };
        let mut selectors = Self {
            vars: DebugVar::ALL.map(|var| lookup(var.name())),
            battle_argument: argument(BATTLE_ARGUMENT),
            load_slot_argument: argument(LOAD_SLOT_ARGUMENT),
        };
        // A tape owns the title front door and every input edge. Preserve
        // read-only tracing, but never inject debug commands into its clock.
        if selectors.is_one(DebugVar::NativeTape) {
            for var in DebugVar::ALL {
                if !matches!(
                    var,
                    DebugVar::NativeTape | DebugVar::Route | DebugVar::Input | DebugVar::SceneTicks
                ) {
                    selectors.vars[var as usize] = None;
                }
            }
            selectors.battle_argument = None;
            selectors.load_slot_argument = None;
        }
        selectors
    }

    /// Whether `var` is set at all, to any value (including empty or non-Unicode).
    #[must_use]
    pub fn present(&self, var: DebugVar) -> bool {
        self.vars[var as usize].is_some()
    }

    /// `var`'s raw OS value, preserving non-Unicode platform strings.
    #[must_use]
    pub fn raw_os(&self, var: DebugVar) -> Option<&OsStr> {
        self.vars[var as usize].as_deref()
    }

    /// `var`'s value when it is set and valid Unicode.
    #[must_use]
    pub fn value(&self, var: DebugVar) -> Option<&str> {
        self.vars[var as usize].as_ref()?.to_str()
    }

    /// Whether `var` is exactly `"1"`.
    #[must_use]
    pub fn is_one(&self, var: DebugVar) -> bool {
        self.value(var) == Some("1")
    }

    /// Reads `var` as a hexadecimal `u16` selector.
    #[must_use]
    pub fn hex_u16(&self, var: DebugVar) -> Option<u16> {
        self.value(var).and_then(parse_hex_u16)
    }

    /// The first `--psiv-debug-battle=<formation>` argument's formation.
    #[must_use]
    pub fn battle_argument(&self) -> Option<&str> {
        self.battle_argument.as_deref()
    }

    /// The first `--psiv-load-slot=<slot>` argument's slot.
    #[must_use]
    pub fn load_slot_argument(&self) -> Option<&str> {
        self.load_slot_argument.as_deref()
    }

    /// Raw path named by `PSIV_DEBUG_SHOT_SCHEDULE`, preserving non-Unicode paths.
    #[must_use]
    pub fn shot_schedule_path(&self) -> Option<&Path> {
        self.raw_os(DebugVar::ShotSchedule).map(Path::new)
    }

    /// `PSIV_DEBUG_SHOT_FRAME`, the single-shot selectors' tick (default 180).
    #[must_use]
    pub fn single_shot_frame(&self) -> u64 {
        self.value(DebugVar::ShotFrame)
            .and_then(|value| value.parse().ok())
            .unwrap_or(DEFAULT_SINGLE_SHOT_FRAME)
    }

    /// Camp debug fixture selected by `PSIV_DEBUG_CAMP`, if any.
    #[must_use]
    pub fn camp_fixture(&self) -> Option<CampFixture> {
        match self.value(DebugVar::Camp) {
            Some("1") => Some(CampFixture::Root),
            Some("telepipe") => Some(CampFixture::Telepipe),
            Some("telepipe-message") => Some(CampFixture::TelepipeMessage),
            Some("telepipe-close") => Some(CampFixture::TelepipeClose),
            _ => None,
        }
    }

    /// Save slot requested by `PSIV_LOAD_SLOT` or `--psiv-load-slot=`.
    ///
    /// A Unicode `PSIV_LOAD_SLOT` value always wins over `--psiv-load-slot=`,
    /// even when invalid; a non-Unicode `PSIV_LOAD_SLOT` answers `None` from
    /// [`Self::value`] and falls through to `--psiv-load-slot=`.
    #[must_use]
    pub fn requested_save_slot(&self) -> RequestedSaveSlot<'_> {
        let Some(raw) = self
            .value(DebugVar::LoadSlot)
            .or_else(|| self.load_slot_argument())
        else {
            return RequestedSaveSlot::Unset;
        };
        match raw.parse::<usize>() {
            Ok(slot @ 1..=3) => RequestedSaveSlot::Slot(slot - 1),
            _ => RequestedSaveSlot::Invalid(raw),
        }
    }

    /// `PSIV_DEBUG_TITLE_AUTOSTART=1`: the title walks its own phases to START.
    #[must_use]
    pub fn title_autostart(&self) -> bool {
        self.is_one(DebugVar::TitleAutostart)
    }

    /// Resolves the opt-in opening input probe and validates its launch context.
    ///
    /// `PSIV_NATIVE_TAPE=1` clears the probe with the other debug commands (see
    /// [`Self::from_lookup`]), so it answers `Ok(None)`. Otherwise `1` or `up`
    /// selects [`OpeningInputProbe::Up`], which requires the retail
    /// autostarted title and unseen scene-dialogue autoclose, and conflicts
    /// with bypassed/fixture startup selectors and retail pace.
    ///
    /// # Errors
    ///
    /// Returns the typed [`OpeningInputConflict`] when the selector is invalid
    /// or conflicts with the rest of the launch configuration.
    pub fn opening_input_probe(&self) -> Result<Option<OpeningInputProbe>, OpeningInputConflict> {
        if !self.present(DebugVar::OpeningInput) {
            return Ok(None);
        }
        let Some(value) = self.value(DebugVar::OpeningInput) else {
            let raw = self
                .raw_os(DebugVar::OpeningInput)
                .map(|value| value.to_string_lossy().into_owned())
                .unwrap_or_default();
            return Err(OpeningInputConflict::InvalidValue(raw));
        };
        let probe = match value {
            "1" | "up" => OpeningInputProbe::Up,
            other => {
                return Err(OpeningInputConflict::InvalidValue(other.to_owned()));
            }
        };
        if self.is_one(DebugVar::NativeTape) {
            return Ok(None);
        }
        if self.present(DebugVar::LoadSlot)
            || self.load_slot_argument().is_some()
            || self.present(DebugVar::VehicleIndex)
            || self.title_bypassed()
        {
            return Err(OpeningInputConflict::Startup);
        }
        if !self.title_autostart() {
            return Err(OpeningInputConflict::TitleAutostartRequired);
        }
        if self.retail_pace_enabled() {
            return Err(OpeningInputConflict::RetailPace);
        }
        if !self.scene_dialogue_autoclose() {
            return Err(OpeningInputConflict::DialogueAutocloseRequired);
        }
        Ok(Some(probe))
    }

    /// Whether both `PSIV_DEBUG_AUTOCLOSE_SCENE=1` and `PSIV_DEBUG_RETAIL_PACE=1`
    /// are enabled (ordinary retail-cadence `Speak` presses instead of unseen autoclose).
    #[must_use]
    pub fn retail_pace_enabled(&self) -> bool {
        self.is_one(DebugVar::AutocloseScene) && self.is_one(DebugVar::RetailPace)
    }

    /// `PSIV_DEBUG_AUTOCLOSE_SCENE=1` without `PSIV_DEBUG_RETAIL_PACE=1`:
    /// scene dialogue lines are acknowledged unseen.
    #[must_use]
    pub fn scene_dialogue_autoclose(&self) -> bool {
        self.is_one(DebugVar::AutocloseScene) && !self.retail_pace_enabled()
    }

    /// Whether the launch selectors bypass the retail title front door.
    #[must_use]
    pub fn title_bypassed(&self) -> bool {
        let title_shot = self.is_one(DebugVar::TitleShot);
        self.requested_save_slot().slot().is_some()
            || self.present(DebugVar::EncounterEntry)
            || self.present(DebugVar::Battle)
            || self.battle_argument().is_some()
            || self.present(DebugVar::BattleWindow)
            || self.present(DebugVar::Vehicle)
            || self.present(DebugVar::VehicleBattle)
            || self.camp_fixture().is_some()
            || self.present(DebugVar::Shop)
            || self.present(DebugVar::Event)
            || ((self.present(DebugVar::Shot) || self.present(DebugVar::ShotSchedule))
                && !title_shot)
    }

    /// Post-boot vehicle mount index (`1..=3`), matching `VehicleIndex`, then
    /// `Vehicle`, then `VehicleBattle` defaulting to `1`.
    #[must_use]
    pub fn debug_vehicle_index(&self) -> Option<u16> {
        self.value(DebugVar::VehicleIndex)
            .or_else(|| self.value(DebugVar::Vehicle))
            .and_then(|value| value.parse::<u16>().ok())
            .filter(|index| (1..=3).contains(index))
            .or_else(|| self.present(DebugVar::VehicleBattle).then_some(1))
    }

    /// Resolved tick for `PSIV_DEBUG_EVENT_FRAME` (default 30, refused below 30).
    #[must_use]
    pub fn event_frame(&self) -> Option<u64> {
        parse_event_frame(self.value(DebugVar::EventFrame))
    }

    /// `PSIV_DEBUG_BATTLE_FORMATION` (hex, default `$008A`).
    #[must_use]
    pub fn battle_formation(&self) -> u16 {
        self.hex_u16(DebugVar::BattleFormation)
            .unwrap_or(DEFAULT_BATTLE_FORMATION)
    }

    /// Optional `PSIV_DEBUG_BATTLE_MAP` (hex field map id).
    #[must_use]
    pub fn battle_map(&self) -> Option<u16> {
        self.hex_u16(DebugVar::BattleMap)
    }

    /// Optional `PSIV_DEBUG_BATTLE_PHASE` (decimal frame phase, trimmed).
    #[must_use]
    pub fn battle_phase(&self) -> Option<usize> {
        self.value(DebugVar::BattlePhase)
            .and_then(|value| value.trim().parse().ok())
    }
}

/// Parses a debug selector's hexadecimal `u16` value, accepting optional
/// surrounding whitespace and an optional `0x`/`0X` prefix.
#[must_use]
pub fn parse_hex_u16(raw: &str) -> Option<u16> {
    let trimmed = raw.trim();
    let digits = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    u16::from_str_radix(digits, 16).ok()
}

/// Event fixtures start after the normal 30-tick setup. Extra idle frames let
/// a capture share the cartridge's palette-cycle phase without changing a
/// runtime clock or a game rule.
#[must_use]
pub fn parse_event_frame(value: Option<&str>) -> Option<u64> {
    match value {
        None => Some(DEFAULT_EVENT_FRAME),
        Some(value) => value
            .parse::<u64>()
            .ok()
            .filter(|tick| *tick >= DEFAULT_EVENT_FRAME),
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use super::{
        DebugVar, LaunchSelectors, OPENING_UP_FIRST_TICK, OPENING_UP_RELEASE_TICK,
        OpeningInputConflict, OpeningInputProbe, parse_event_frame, parse_hex_u16,
    };
    use psiv_runtime::Button;

    fn lookup(env: &[(&str, &str)]) -> LaunchSelectors {
        LaunchSelectors::from_lookup(
            |name| {
                env.iter()
                    .find_map(|(key, value)| (*key == name).then(|| OsString::from(*value)))
            },
            Vec::new(),
        )
    }

    #[test]
    fn every_variable_sits_at_its_own_index_with_a_distinct_name() {
        for (index, var) in DebugVar::ALL.into_iter().enumerate() {
            assert_eq!(var as usize, index, "{var:?}");
            assert!(var.name().starts_with("PSIV_"), "{var:?}");
        }
        let mut names: Vec<&str> = DebugVar::ALL.map(DebugVar::name).to_vec();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), DebugVar::ALL.len());
    }

    #[test]
    fn presence_value_and_one_keep_the_environment_predicates() {
        #[cfg(unix)]
        let not_unicode = {
            use std::os::unix::ffi::OsStringExt;
            OsString::from_vec(vec![0x66, 0xff])
        };
        #[cfg(not(unix))]
        let not_unicode = OsString::from("x");
        let config = LaunchSelectors::from_lookup(
            |name| match name {
                "PSIV_DEBUG_INPUT" => Some("1".into()),
                "PSIV_DEBUG_ROUTE" => Some("true".into()),
                "PSIV_DEBUG_SHOT" => Some(not_unicode.clone()),
                "PSIV_DEBUG_EVENT" => Some(OsString::new()),
                _ => None,
            },
            Vec::new(),
        );
        assert!(config.present(DebugVar::Input));
        assert_eq!(config.value(DebugVar::Input), Some("1"));
        assert_eq!(config.value(DebugVar::Route), Some("true"));
        assert!(!config.present(DebugVar::Camp));
        assert_eq!(config.value(DebugVar::Camp), None);
        // An empty value is still set.
        assert!(config.present(DebugVar::Event));
        assert_eq!(config.value(DebugVar::Event), Some(""));
        if cfg!(unix) {
            // `var_os` sees a non-Unicode value; `var` does not.
            assert!(config.present(DebugVar::Shot));
            assert_eq!(config.value(DebugVar::Shot), None);
        }
    }

    #[test]
    fn the_first_matching_argument_names_the_battle_and_the_slot() {
        let config = LaunchSelectors::from_lookup(
            |_| None,
            [
                "godot",
                "--psiv-debug-battle=0x88",
                "--psiv-debug-battle=0x89",
                "--psiv-load-slot=2",
            ]
            .map(OsString::from),
        );
        assert_eq!(config.battle_argument(), Some("0x88"));
        assert_eq!(config.load_slot_argument(), Some("2"));
        let none = LaunchSelectors::from_lookup(
            |_| None,
            ["godot", "--psiv-debug-battle"].map(OsString::from),
        );
        assert_eq!(none.battle_argument(), None);
        assert_eq!(none.load_slot_argument(), None);
    }

    #[test]
    fn the_schedule_is_its_own_variable() {
        let config = LaunchSelectors::from_lookup(
            |name| (name == "PSIV_DEBUG_SHOT_SCHEDULE").then(|| "/r/schedule.json".into()),
            Vec::new(),
        );
        assert_eq!(DebugVar::ShotSchedule.name(), "PSIV_DEBUG_SHOT_SCHEDULE");
        assert_eq!(
            config.value(DebugVar::ShotSchedule),
            Some("/r/schedule.json")
        );
        assert!(!config.present(DebugVar::Shot));
        assert!(!config.present(DebugVar::ShotFrame));
    }

    #[test]
    fn parse_hex_u16_accepts_optional_prefix_and_refuses_invalid_inputs() {
        assert_eq!(parse_hex_u16("0x8A"), Some(0x008A));
        assert_eq!(parse_hex_u16("0X8a"), Some(0x008A));
        assert_eq!(parse_hex_u16(" 8A "), Some(0x008A));
        for bad in ["", "0x", "0x0x8A", "10000", "zz"] {
            assert_eq!(parse_hex_u16(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn the_default_and_explicit_event_frames_keep_the_setup() {
        assert_eq!(parse_event_frame(None), Some(30));
        assert_eq!(parse_event_frame(Some("30")), Some(30));
        assert_eq!(parse_event_frame(Some("35")), Some(35));
    }

    #[test]
    fn an_invalid_or_premature_event_frame_is_refused() {
        for value in ["", "-1", "0", "29", "3.5", "x", "18446744073709551616"] {
            assert_eq!(parse_event_frame(Some(value)), None, "{value}");
        }
    }

    #[test]
    fn opening_input_probe_has_an_exact_window_and_typed_conflicts() {
        for value in ["1", "up"] {
            let selectors = lookup(&[
                ("PSIV_DEBUG_OPENING_INPUT", value),
                ("PSIV_DEBUG_TITLE_AUTOSTART", "1"),
                ("PSIV_DEBUG_AUTOCLOSE_SCENE", "1"),
                ("PSIV_DEBUG_TITLE_SHOT", "1"),
                ("PSIV_DEBUG_SHOT", "/r/opening.png"),
                ("PSIV_DEBUG_STATE", "/r/opening.json"),
                ("PSIV_DEBUG_INPUT", "1"),
                ("PSIV_DEBUG_SCENE_TICKS", "1"),
            ]);
            assert_eq!(
                selectors.opening_input_probe(),
                Ok(Some(OpeningInputProbe::Up)),
                "{value}"
            );
        }

        let probe = OpeningInputProbe::Up;
        assert_eq!(probe.button_at(OPENING_UP_FIRST_TICK - 1), None);
        assert_eq!(probe.button_at(OPENING_UP_FIRST_TICK), Some(Button::Up));
        assert_eq!(
            probe.button_at(OPENING_UP_RELEASE_TICK - 1),
            Some(Button::Up)
        );
        assert_eq!(probe.button_at(OPENING_UP_RELEASE_TICK), None);
        let edges: Vec<_> = (0..=3360)
            .filter_map(|tick| probe.edge_at(tick).map(|edge| (tick, edge)))
            .collect();
        assert_eq!(
            edges,
            [(3344, (Button::Up, true)), (3352, (Button::Up, false))]
        );

        assert_eq!(LaunchSelectors::default().opening_input_probe(), Ok(None));
        for bad in ["", "0", "yes", "Up", "down"] {
            let selectors = lookup(&[("PSIV_DEBUG_OPENING_INPUT", bad)]);
            assert_eq!(
                selectors.opening_input_probe(),
                Err(OpeningInputConflict::InvalidValue(bad.to_owned())),
                "{bad:?}"
            );
        }

        let required = [
            ("PSIV_DEBUG_OPENING_INPUT", "1"),
            ("PSIV_DEBUG_TITLE_AUTOSTART", "1"),
            ("PSIV_DEBUG_AUTOCLOSE_SCENE", "1"),
        ];
        assert_eq!(
            lookup(&[
                ("PSIV_DEBUG_OPENING_INPUT", "1"),
                ("PSIV_DEBUG_AUTOCLOSE_SCENE", "1"),
            ])
            .opening_input_probe(),
            Err(OpeningInputConflict::TitleAutostartRequired)
        );
        assert_eq!(
            lookup(&[
                ("PSIV_DEBUG_OPENING_INPUT", "1"),
                ("PSIV_DEBUG_TITLE_AUTOSTART", "1"),
            ])
            .opening_input_probe(),
            Err(OpeningInputConflict::DialogueAutocloseRequired)
        );
        assert_eq!(
            lookup(&[
                ("PSIV_DEBUG_OPENING_INPUT", "1"),
                ("PSIV_DEBUG_TITLE_AUTOSTART", "1"),
                ("PSIV_DEBUG_AUTOCLOSE_SCENE", "1"),
                ("PSIV_DEBUG_RETAIL_PACE", "1"),
            ])
            .opening_input_probe(),
            Err(OpeningInputConflict::RetailPace)
        );
        assert_eq!(
            lookup(&[
                ("PSIV_DEBUG_OPENING_INPUT", "1"),
                ("PSIV_DEBUG_TITLE_AUTOSTART", "1"),
                ("PSIV_DEBUG_AUTOCLOSE_SCENE", "1"),
                ("PSIV_DEBUG_SHOT", "/r/opening.png"),
            ])
            .opening_input_probe(),
            Err(OpeningInputConflict::Startup),
            "PSIV_DEBUG_SHOT without PSIV_DEBUG_TITLE_SHOT bypasses the title"
        );
        for conflict in [
            ("PSIV_LOAD_SLOT", "1"),
            ("PSIV_DEBUG_EVENT", "0x7F01"),
            ("PSIV_DEBUG_CAMP", "1"),
            ("PSIV_DEBUG_ENCOUNTER_ENTRY", "0x8A"),
            ("PSIV_DEBUG_BATTLE", "0x88"),
            ("PSIV_DEBUG_VEHICLE_INDEX", "1"),
            ("PSIV_DEBUG_SHOP", "0"),
        ] {
            let mut env = required.to_vec();
            env.push(("PSIV_DEBUG_TITLE_SHOT", "1"));
            env.push(conflict);
            assert_eq!(
                lookup(&env).opening_input_probe(),
                Err(OpeningInputConflict::Startup),
                "{conflict:?}"
            );
        }

        let tape = LaunchSelectors::from_lookup(
            |name| match name {
                "PSIV_NATIVE_TAPE" => Some("1".into()),
                "PSIV_DEBUG_OPENING_INPUT" => Some("up".into()),
                "PSIV_DEBUG_TITLE_AUTOSTART" => Some("1".into()),
                "PSIV_DEBUG_AUTOCLOSE_SCENE" => Some("1".into()),
                _ => None,
            },
            Vec::new(),
        );
        assert!(tape.present(DebugVar::NativeTape));
        assert!(!tape.present(DebugVar::OpeningInput));
        assert_eq!(
            tape.opening_input_probe(),
            Ok(None),
            "the native tape owns input and clears the opening probe"
        );
    }
}
