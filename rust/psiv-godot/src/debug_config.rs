//! The debug selectors, read once.
//!
//! The `PSIV_DEBUG_*` variables, `PSIV_LOAD_SLOT`, `PSIV_NATIVE_TAPE` and the
//! `--psiv-debug-battle=` and `--psiv-load-slot=` arguments are read the
//! first time any of them is asked for. Nothing in the process sets them
//! after it starts, so the per-frame hooks ask this snapshot instead of the
//! environment. Each question keeps the predicate its caller always used:
//! [`present`] is `var_os(..).is_some()`, [`value`] is `var(..).ok()` (a
//! non-Unicode value answers `None`), and [`is_one`] is a value of `1`.
//! [`shot_schedule`] is the capture schedule `PSIV_DEBUG_SHOT_SCHEDULE`
//! names, read and checked once.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::path::Path;
use std::sync::OnceLock;

use godot::prelude::godot_error;

/// A selector variable the shell reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DebugVar {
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
    const ALL: [DebugVar; 29] = [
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
    pub(crate) const fn name(self) -> &'static str {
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

const BATTLE_ARGUMENT: &str = "--psiv-debug-battle=";
const LOAD_SLOT_ARGUMENT: &str = "--psiv-load-slot=";

/// The selectors as the process started with them.
#[derive(Debug)]
struct DebugConfig {
    vars: [Option<OsString>; DebugVar::ALL.len()],
    /// The first `--psiv-debug-battle=` argument's value.
    battle_argument: Option<String>,
    /// The first `--psiv-load-slot=` argument's value.
    load_slot_argument: Option<String>,
}

impl DebugConfig {
    fn read(
        lookup: impl Fn(&str) -> Option<OsString>,
        arguments: impl IntoIterator<Item = OsString>,
    ) -> DebugConfig {
        let arguments: Vec<OsString> = arguments.into_iter().collect();
        let argument = |prefix: &str| {
            arguments
                .iter()
                .filter_map(|argument| argument.to_str())
                .find_map(|argument| argument.strip_prefix(prefix).map(str::to_owned))
        };
        DebugConfig {
            vars: DebugVar::ALL.map(|var| lookup(var.name())),
            battle_argument: argument(BATTLE_ARGUMENT),
            load_slot_argument: argument(LOAD_SLOT_ARGUMENT),
        }
    }

    fn present(&self, var: DebugVar) -> bool {
        self.vars[var as usize].is_some()
    }

    fn value(&self, var: DebugVar) -> Option<&str> {
        self.vars[var as usize].as_ref()?.to_str()
    }
}

fn config() -> &'static DebugConfig {
    static CONFIG: OnceLock<DebugConfig> = OnceLock::new();
    CONFIG.get_or_init(|| DebugConfig::read(|name| std::env::var_os(name), std::env::args_os()))
}

/// Whether `var` is set at all, to any value.
pub(crate) fn present(var: DebugVar) -> bool {
    config().present(var)
}

/// `var`'s value, when it is set and Unicode.
pub(crate) fn value(var: DebugVar) -> Option<&'static str> {
    config().value(var)
}

/// Whether `var` is exactly `1`.
pub(crate) fn is_one(var: DebugVar) -> bool {
    value(var) == Some("1")
}

/// The first `--psiv-debug-battle=<formation>` argument's formation.
pub(crate) fn battle_argument() -> Option<&'static str> {
    config().battle_argument.as_deref()
}

/// The first `--psiv-load-slot=<slot>` argument's slot.
pub(crate) fn load_slot_argument() -> Option<&'static str> {
    config().load_slot_argument.as_deref()
}

/// Parses a debug selector's hexadecimal `u16` value, accepting optional
/// surrounding whitespace and an optional `0x`/`0X` prefix.
pub(crate) fn parse_hex_u16(raw: &str) -> Option<u16> {
    let trimmed = raw.trim();
    let digits = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    u16::from_str_radix(digits, 16).ok()
}

/// Reads `var` as a hexadecimal `u16` selector.
pub(crate) fn hex_u16(var: DebugVar) -> Option<u16> {
    value(var).and_then(parse_hex_u16)
}

/// One capture a schedule asks for: the viewport at `tick` to the PNG `shot`
/// and, when `state` names a file, the runtime state at that tick to it.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ShotScheduleEntry {
    pub(crate) tick: u64,
    pub(crate) shot: String,
    #[serde(default)]
    pub(crate) state: Option<String>,
}

/// The schedule in `text`: a JSON array of `{"tick", "shot", "state"}`
/// entries, `state` optional. Several entries may share a tick (one picture,
/// several files). Refused: text that is not such an array, an empty
/// schedule, an empty path, and a path two entries name, whose second write
/// would replace the first.
pub(crate) fn parse_shot_schedule(text: &str) -> Result<Vec<ShotScheduleEntry>, String> {
    let entries: Vec<ShotScheduleEntry> =
        serde_json::from_str(text).map_err(|error| error.to_string())?;
    if entries.is_empty() {
        return Err("the schedule names no capture".into());
    }
    let mut paths = BTreeSet::new();
    let named = entries
        .iter()
        .flat_map(|entry| std::iter::once(&entry.shot).chain(&entry.state));
    for path in named {
        if path.is_empty() {
            return Err("a capture path is empty".into());
        }
        if !paths.insert(path) {
            return Err(format!("{path} is named twice"));
        }
    }
    Ok(entries)
}

/// The capture schedule `PSIV_DEBUG_SHOT_SCHEDULE` names, read once; `None`
/// when the variable is unset. A schedule that cannot be read or is refused
/// is reported once and captures nothing: the single-shot selectors never
/// stand in for it.
pub(crate) fn shot_schedule() -> Option<&'static [ShotScheduleEntry]> {
    static SCHEDULE: OnceLock<Option<Vec<ShotScheduleEntry>>> = OnceLock::new();
    SCHEDULE
        .get_or_init(|| {
            let path = config().vars[DebugVar::ShotSchedule as usize].as_deref()?;
            let path = Path::new(path);
            let read = std::fs::read_to_string(path).map_err(|error| error.to_string());
            Some(
                read.and_then(|text| parse_shot_schedule(&text))
                    .unwrap_or_else(|error| {
                        godot_error!("debug: shot schedule {}: {error}", path.display());
                        Vec::new()
                    }),
            )
        })
        .as_deref()
}

/// The entries of `schedule` captured at `tick`, in schedule order.
pub(crate) fn scheduled_at(
    schedule: &[ShotScheduleEntry],
    tick: u64,
) -> impl Iterator<Item = &ShotScheduleEntry> {
    schedule.iter().filter(move |entry| entry.tick == tick)
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use super::{DebugConfig, DebugVar, ShotScheduleEntry, parse_shot_schedule, scheduled_at};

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
        let config = DebugConfig::read(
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
        let config = DebugConfig::read(
            |_| None,
            [
                "godot",
                "--psiv-debug-battle=0x88",
                "--psiv-debug-battle=0x89",
                "--psiv-load-slot=2",
            ]
            .map(OsString::from),
        );
        assert_eq!(config.battle_argument.as_deref(), Some("0x88"));
        assert_eq!(config.load_slot_argument.as_deref(), Some("2"));
        let none = DebugConfig::read(
            |_| None,
            ["godot", "--psiv-debug-battle"].map(OsString::from),
        );
        assert_eq!(none.battle_argument, None);
        assert_eq!(none.load_slot_argument, None);
    }

    fn entry(tick: u64, shot: &str, state: Option<&str>) -> ShotScheduleEntry {
        ShotScheduleEntry {
            tick,
            shot: shot.into(),
            state: state.map(Into::into),
        }
    }

    #[test]
    fn the_schedule_is_its_own_variable() {
        let config = DebugConfig::read(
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
    fn a_schedule_keeps_distinct_ticks_and_shares_one_tick_in_order() {
        let schedule = parse_shot_schedule(
            r#"[{"tick": 511, "shot": "/r/page-t511.png", "state": "/r/page-state.json"},
                {"tick": 514, "shot": "/r/window-t514.png", "state": "/r/window-state.json"},
                {"tick": 514, "shot": "/r/portrait-t514.png"},
                {"tick": 605, "shot": "/r/options-t605.png", "state": null}]"#,
        )
        .unwrap();
        assert_eq!(
            schedule,
            [
                entry(511, "/r/page-t511.png", Some("/r/page-state.json")),
                entry(514, "/r/window-t514.png", Some("/r/window-state.json")),
                entry(514, "/r/portrait-t514.png", None),
                entry(605, "/r/options-t605.png", None),
            ]
        );
        let shots = |tick| {
            scheduled_at(&schedule, tick)
                .map(|entry| entry.shot.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(shots(514), ["/r/window-t514.png", "/r/portrait-t514.png"]);
        assert_eq!(shots(511), ["/r/page-t511.png"]);
        assert!(shots(512).is_empty());
    }

    #[test]
    fn an_empty_malformed_or_overwriting_schedule_is_refused() {
        for (text, reason) in [
            ("", "EOF while parsing"),
            ("[]", "names no capture"),
            ("{}", "invalid type: map"),
            (r#"[{"tick": 1}]"#, "missing field `shot`"),
            (
                r#"[{"tick": -1, "shot": "/r/a.png"}]"#,
                "invalid value: integer `-1`",
            ),
            (
                r#"[{"tick": 1, "shot": "/r/a.png", "frame": 2}]"#,
                "unknown field `frame`",
            ),
            (r#"[{"tick": 1, "shot": ""}]"#, "a capture path is empty"),
            (
                r#"[{"tick": 1, "shot": "/r/a.png", "state": ""}]"#,
                "a capture path is empty",
            ),
            (
                r#"[{"tick": 1, "shot": "/r/a.png"}, {"tick": 2, "shot": "/r/a.png"}]"#,
                "/r/a.png is named twice",
            ),
            (
                r#"[{"tick": 1, "shot": "/r/a.png", "state": "/r/s.json"},
                    {"tick": 1, "shot": "/r/b.png", "state": "/r/s.json"}]"#,
                "/r/s.json is named twice",
            ),
        ] {
            let error = parse_shot_schedule(text).expect_err(text);
            assert!(error.contains(reason), "{text}: {error}");
        }
    }

    #[test]
    fn parse_hex_u16_accepts_optional_prefix_and_refuses_invalid_inputs() {
        assert_eq!(super::parse_hex_u16("0x8A"), Some(0x008A));
        assert_eq!(super::parse_hex_u16("0X8a"), Some(0x008A));
        assert_eq!(super::parse_hex_u16(" 8A "), Some(0x008A));
        for bad in ["", "0x", "0x0x8A", "10000", "zz"] {
            assert_eq!(super::parse_hex_u16(bad), None, "{bad:?}");
        }
    }
}
