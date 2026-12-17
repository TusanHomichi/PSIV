//! Host button probes for scheduled captures. The host owns delivery.

use super::selectors::{DebugVar, LaunchSelectors};
use psiv_runtime::Button;
use std::fmt;

/// First shell tick of the opening input probe's ordinary Up hold (inclusive).
pub const OPENING_UP_FIRST_TICK: u64 = 3344;

/// Shell tick the opening input probe releases Up (exclusive).
pub const OPENING_UP_RELEASE_TICK: u64 = 3352;

/// Ordinary host buttons requested by a scheduled diagnostic. The shell
/// supplies the edges and the harness checks the pad that reaches it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputProbe {
    /// Hold Up after first control, on shell ticks 3344 through 3351.
    OpeningUp,
    /// Accept the initial choice at Chaz's house.
    HouseYes,
    /// Move to NO and accept it.
    HouseNo,
    /// Cancel with the cursor still on YES.
    HouseCancel,
}

impl InputProbe {
    /// Button held on shell tick `tick`, if any. The original SceneTree
    /// pressed on frames 450 and 500. Its field node began one frame later.
    #[must_use]
    pub fn button_at(self, tick: u64) -> Option<Button> {
        match (self, tick) {
            (Self::OpeningUp, OPENING_UP_FIRST_TICK..OPENING_UP_RELEASE_TICK) => Some(Button::Up),
            (Self::HouseNo, 449) => Some(Button::Down),
            (Self::HouseYes | Self::HouseNo, 499) => Some(Button::Speak),
            (Self::HouseCancel, 499) => Some(Button::Cancel),
            _ => None,
        }
    }

    /// The cursor must have finished opening before either direction or
    /// confirmation. Check it before passing the pad to the runtime.
    pub(super) fn expected_choice(self, tick: u64) -> Option<usize> {
        match (self, tick) {
            (Self::HouseNo, 499) => Some(1),
            (Self::HouseYes | Self::HouseNo | Self::HouseCancel, 449 | 499) => Some(0),
            _ => None,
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

/// Why the requested host input is incompatible with the launch selectors.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InputProbeError {
    /// The scheduled house dialogue cannot produce the requested input.
    House(&'static str),
    /// A competing selector could change which scene receives a button.
    Conflict(DebugVar),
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

impl fmt::Display for InputProbeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::House(reason) => write!(formatter, "PSIV_DEBUG_HOUSE_ANSWER {reason}"),
            Self::Conflict(key) => write!(
                formatter,
                "PSIV_DEBUG_HOUSE_ANSWER conflicts with {}",
                key.name()
            ),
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

impl std::error::Error for InputProbeError {}

impl LaunchSelectors {
    fn house_answer(&self) -> Result<InputProbe, InputProbeError> {
        use InputProbeError::House;
        for key in DebugVar::ALL {
            if !matches!(
                key,
                DebugVar::AutocloseScene
                    | DebugVar::HouseAnswer
                    | DebugVar::Event
                    | DebugVar::LoadSlot
                    | DebugVar::RetailPace
                    | DebugVar::ShotSchedule
                    | DebugVar::Input
                    | DebugVar::Route
                    | DebugVar::SceneTicks
            ) && self.present(key)
            {
                return Err(InputProbeError::Conflict(key));
            }
        }
        if self.load_slot_argument().is_some() || self.battle_argument().is_some() {
            return Err(House("conflicts with command-line startup selectors"));
        }
        if self.requested_save_slot().slot().is_none() {
            return Err(House("requires PSIV_LOAD_SLOT=1, 2 or 3"));
        }
        if self.hex_u16(DebugVar::Event) != Some(0x3B) {
            return Err(House("requires PSIV_DEBUG_EVENT=3B"));
        }
        if !self.retail_pace_enabled() {
            return Err(House(
                "requires PSIV_DEBUG_RETAIL_PACE=1 and PSIV_DEBUG_AUTOCLOSE_SCENE=1",
            ));
        }
        if self
            .shot_schedule_path()
            .is_none_or(|p| p.as_os_str().is_empty())
        {
            return Err(House("requires PSIV_DEBUG_SHOT_SCHEDULE"));
        }
        match self.value(DebugVar::HouseAnswer) {
            Some("yes") => Ok(InputProbe::HouseYes),
            Some("no") => Ok(InputProbe::HouseNo),
            Some("cancel") => Ok(InputProbe::HouseCancel),
            _ => Err(House("must be yes, no or cancel")),
        }
    }

    /// Whether this launch requests host input, including a malformed
    /// selector. Check isolation before opening any settings or save slots.
    #[must_use]
    pub fn requests_input_probe(&self) -> bool {
        self.present(DebugVar::OpeningInput) || self.present(DebugVar::HouseAnswer)
    }

    /// Resolve the host input after the native tape has claimed its clock.
    ///
    /// # Errors
    ///
    /// Refuses conflicting startup paths and incompatible pacing or inputs.
    pub fn input_probe(&self) -> Result<Option<InputProbe>, InputProbeError> {
        if self.present(DebugVar::HouseAnswer) {
            return self.house_answer().map(Some);
        }
        if !self.present(DebugVar::OpeningInput) {
            return Ok(None);
        }
        let Some(value) = self.value(DebugVar::OpeningInput) else {
            let raw = self
                .raw_os(DebugVar::OpeningInput)
                .map(|value| value.to_string_lossy().into_owned())
                .unwrap_or_default();
            return Err(InputProbeError::InvalidValue(raw));
        };
        let probe = match value {
            "1" | "up" => InputProbe::OpeningUp,
            other => {
                return Err(InputProbeError::InvalidValue(other.to_owned()));
            }
        };
        if self.present(DebugVar::LoadSlot)
            || self.load_slot_argument().is_some()
            || self.present(DebugVar::VehicleIndex)
            || self.title_bypassed()
        {
            return Err(InputProbeError::Startup);
        }
        if !self.title_autostart() {
            return Err(InputProbeError::TitleAutostartRequired);
        }
        if self.retail_pace_enabled() {
            return Err(InputProbeError::RetailPace);
        }
        if !self.scene_dialogue_autoclose() {
            return Err(InputProbeError::DialogueAutocloseRequired);
        }
        Ok(Some(probe))
    }
}
