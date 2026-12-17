//! Capture-schedule parsing and per-tick shot/state path resolution.
//!
//! Keeps invalid schedules distinct from unset ones so a broken
//! `PSIV_DEBUG_SHOT_SCHEDULE` captures nothing and never silently falls back
//! to `PSIV_DEBUG_SHOT` or `PSIV_DEBUG_STATE`.

use std::collections::BTreeSet;
use std::fmt;
use std::path::{Path, PathBuf};

use super::selectors::{DebugVar, LaunchSelectors};

pub use psiv_data::capture::ShotScheduleEntry;

/// Failure reading or validating the file named by `PSIV_DEBUG_SHOT_SCHEDULE`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShotScheduleError {
    pub path: PathBuf,
    pub message: String,
}

impl fmt::Display for ShotScheduleError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.path.display(), self.message)
    }
}

impl std::error::Error for ShotScheduleError {}

/// Resolved capture schedule state from `PSIV_DEBUG_SHOT_SCHEDULE`.
///
/// Keeping [`ShotSchedule::Invalid`] distinct from [`ShotSchedule::Unset`]
/// enforces the rule that an unreadable or malformed schedule captures nothing
/// and single-shot selectors never stand in for it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ShotSchedule {
    /// `PSIV_DEBUG_SHOT_SCHEDULE` was not set.
    #[default]
    Unset,
    /// Validated schedule entries in file order.
    Entries(Vec<ShotScheduleEntry>),
    /// `PSIV_DEBUG_SHOT_SCHEDULE` was set, but reading or validating it failed.
    Invalid(ShotScheduleError),
}

impl ShotSchedule {
    /// Check that a house probe will see the prompt, selected cursor and
    /// answer. These are pre-step labels for the original deferred shots.
    /// Later pairs can follow the scene through the recovery and fade-in.
    ///
    /// # Errors
    ///
    /// Rejects missing or unexpected frames and shots without paired state.
    pub fn check_input_schedule(&self, selectors: &LaunchSelectors) -> Result<(), String> {
        if selectors.present(DebugVar::HouseAnswer)
            && !self.as_slice().is_some_and(|entries| {
                entries.iter().take(3).map(|e| e.tick).eq([400, 480, 620])
                    && entries.windows(2).all(|pair| pair[0].tick < pair[1].tick)
                    && entries.iter().all(|e| e.state.is_some())
            })
        {
            return Err(
                "house answer requires paired shots and states at ticks 400, 480 and 620".into(),
            );
        }
        Ok(())
    }

    /// Resolves `PSIV_DEBUG_SHOT_SCHEDULE` using an explicit file reader.
    #[must_use]
    pub fn from_selector(
        selectors: &LaunchSelectors,
        read_file: impl FnOnce(&Path) -> Result<String, String>,
    ) -> Self {
        let Some(path) = selectors.shot_schedule_path() else {
            return Self::Unset;
        };
        match read_file(path).and_then(|text| parse_shot_schedule(&text)) {
            Ok(entries) => Self::Entries(entries),
            Err(message) => Self::Invalid(ShotScheduleError {
                path: path.to_path_buf(),
                message,
            }),
        }
    }

    /// Active schedule slice: `None` when unset, `Some(entries)` when valid,
    /// and `Some(&[])` when configured but invalid (preventing single-shot
    /// fallback).
    #[must_use]
    pub fn as_slice(&self) -> Option<&[ShotScheduleEntry]> {
        match self {
            Self::Unset => None,
            Self::Entries(entries) => Some(entries.as_slice()),
            Self::Invalid(_) => Some(&[]),
        }
    }

    /// The validation or read error when `PSIV_DEBUG_SHOT_SCHEDULE` was set
    /// but failed to load.
    #[must_use]
    pub fn error(&self) -> Option<&ShotScheduleError> {
        match self {
            Self::Invalid(error) => Some(error),
            Self::Unset | Self::Entries(_) => None,
        }
    }

    /// Whether `PSIV_DEBUG_SHOT_SCHEDULE` was configured (even if invalid).
    #[must_use]
    pub const fn is_configured(&self) -> bool {
        !matches!(self, Self::Unset)
    }

    /// Entries scheduled for `tick`, in schedule order.
    pub fn scheduled_at(&self, tick: u64) -> impl Iterator<Item = &ShotScheduleEntry> {
        let entries: &[ShotScheduleEntry] = match self {
            Self::Entries(entries) => entries.as_slice(),
            Self::Unset | Self::Invalid(_) => &[],
        };
        scheduled_at(entries, tick)
    }

    /// Screenshot paths scheduled for `tick`, or `single()` only when the
    /// schedule is [`ShotSchedule::Unset`].
    #[must_use]
    pub fn shot_paths_with(
        &self,
        tick: u64,
        single: impl FnOnce() -> Option<String>,
    ) -> Vec<String> {
        match self.as_slice() {
            Some(entries) => scheduled_at(entries, tick)
                .map(|entry| entry.shot.clone())
                .collect(),
            None => single().into_iter().collect(),
        }
    }
}

/// The schedule in `text`: a JSON array of `{"tick", "shot", "state"}`
/// entries, `state` optional. Several entries may share a tick (one picture,
/// several files). Refused: text that is not such an array, an empty
/// schedule, an empty path, and a path two entries name, whose second write
/// would replace the first.
pub fn parse_shot_schedule(text: &str) -> Result<Vec<ShotScheduleEntry>, String> {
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

/// The entries of `schedule` captured at `tick`, in schedule order.
pub fn scheduled_at(
    schedule: &[ShotScheduleEntry],
    tick: u64,
) -> impl Iterator<Item = &ShotScheduleEntry> {
    schedule.iter().filter(move |entry| entry.tick == tick)
}

/// The file `PSIV_DEBUG_SHOT=<path>` names at `tick`: `path` at tick `at`,
/// or with `PSIV_DEBUG_SHOT_LAST=<last>` every tick from `at` through `last`,
/// each to `<path stem>-t<tick>.png`, so a frame sweep is one run.
#[must_use]
pub fn single_shot_path(path: &str, at: u64, last: Option<u64>, tick: u64) -> Option<String> {
    match last {
        None => (tick == at).then(|| path.to_owned()),
        Some(last) => (at..=last).contains(&tick).then(|| {
            let stem = path.strip_suffix(".png").unwrap_or(path);
            format!("{stem}-t{tick}.png")
        }),
    }
}

impl LaunchSelectors {
    /// Screenshot paths to capture at `tick` for field/scene/battle hooks, in
    /// schedule order. Never falls back to `PSIV_DEBUG_SHOT` when `schedule`
    /// is configured (valid or invalid).
    #[must_use]
    pub fn shot_paths_at(&self, schedule: &ShotSchedule, tick: u64) -> Vec<String> {
        schedule.shot_paths_with(tick, || {
            let path = self.value(DebugVar::Shot)?;
            let last = self
                .value(DebugVar::ShotLast)
                .and_then(|value| value.parse().ok());
            single_shot_path(path, self.single_shot_frame(), last, tick)
        })
    }

    /// Screenshot paths to capture at `tick` for `PSIV_DEBUG_TITLE_SHOT=1`.
    /// Single-shot title captures match `single_shot_frame()` only (ignoring
    /// `PSIV_DEBUG_SHOT_LAST`).
    #[must_use]
    pub fn title_shot_paths_at(&self, schedule: &ShotSchedule, tick: u64) -> Vec<String> {
        if !self.is_one(DebugVar::TitleShot) {
            return Vec::new();
        }
        schedule.shot_paths_with(tick, || {
            let path = self.value(DebugVar::Shot)?;
            (tick == self.single_shot_frame()).then(|| path.to_owned())
        })
    }

    /// State-dump paths to capture at `tick`, in schedule order. Never falls
    /// back to `PSIV_DEBUG_STATE` when `schedule` is configured (valid or
    /// invalid).
    #[must_use]
    pub fn state_paths_at<'a>(&'a self, schedule: &'a ShotSchedule, tick: u64) -> Vec<&'a str> {
        match schedule.as_slice() {
            Some(entries) => scheduled_at(entries, tick)
                .filter_map(|entry| entry.state.as_deref())
                .collect(),
            None => self
                .value(DebugVar::State)
                .filter(|_| tick == self.single_shot_frame())
                .into_iter()
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ShotScheduleEntry, parse_shot_schedule, scheduled_at, single_shot_path};

    fn entry(tick: u64, shot: &str, state: Option<&str>) -> ShotScheduleEntry {
        ShotScheduleEntry {
            tick,
            shot: shot.into(),
            state: state.map(Into::into),
        }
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
