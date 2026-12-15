//! Phase targets shared by ending capture and verification. Oracle frame
//! numbers, image digests, viewports and comparison regions belong to the
//! verifier. The presentation harness decides when a completed tick qualifies.

use serde::Serialize;

/// Last completed tick at which a staff phase can qualify.
pub const STAFF_DEADLINE: u64 = 45_000;
/// Last completed tick at which a credits phase can qualify.
pub const CREDITS_DEADLINE: u64 = 62_000;

/// A label and the observed state that distinguishes it from earlier phases.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct Phase<S> {
    /// Basename for the image and key in the observation sequence.
    pub label: &'static str,
    /// Values sampled at the completed tick.
    #[serde(flatten)]
    pub state: S,
}

/// Staff roll text and palette evidence.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct StaffState {
    /// The text plane is still visible.
    pub visible: bool,
    /// Palette line 2, entry 15.
    pub word47: u16,
}

/// Credits scroll registers and palette samples.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct CreditsState {
    /// Active credits stage.
    pub stage: u8,
    /// Retail TextCounter.
    pub text_counter: u16,
    /// Plane A vertical scroll.
    pub fg_y: u16,
    /// Plane B vertical scroll.
    pub bg_y: u16,
    /// Two-cell vertical scroll mode.
    pub column_scroll: bool,
    /// Palette line 0, entry 0.
    pub word0: u16,
    /// Palette line 1, entry 2.
    pub word18: u16,
    /// Palette line 1, entry 14.
    pub word30: u16,
    /// Palette line 2, entry 15.
    pub word47: u16,
    /// Palette line 3, entry 2.
    pub word50: u16,
}

/// Ordered staff fade and first clear.
pub const STAFF_PHASES: [Phase<StaffState>; 6] = [
    Phase {
        label: "before",
        state: StaffState {
            visible: true,
            word47: 0xEEE,
        },
    },
    Phase {
        label: "fall",
        state: StaffState {
            visible: true,
            word47: 0x888,
        },
    },
    Phase {
        label: "dark",
        state: StaffState {
            visible: true,
            word47: 0x222,
        },
    },
    Phase {
        label: "rise",
        state: StaffState {
            visible: true,
            word47: 0xAAA,
        },
    },
    Phase {
        label: "after",
        state: StaffState {
            visible: true,
            word47: 0xEEE,
        },
    },
    Phase {
        label: "cleared",
        state: StaffState {
            visible: false,
            word47: 0xEEE,
        },
    },
];

/// Ordered credits scroll, ramp and tone checks.
pub const CREDITS_PHASES: [Phase<CreditsState>; 8] = [
    Phase {
        label: "stage1_entry",
        state: CreditsState {
            stage: 1,
            text_counter: 0x0019,
            fg_y: 0x0000,
            bg_y: 0xFF39,
            column_scroll: false,
            word0: 0x0000,
            word18: 0x0000,
            word30: 0x0000,
            word47: 0x0EEE,
            word50: 0x08EE,
        },
    },
    Phase {
        label: "stage1_scroll",
        state: CreditsState {
            stage: 1,
            text_counter: 0x0156,
            fg_y: 0x0000,
            bg_y: 0x0076,
            column_scroll: false,
            word0: 0x0000,
            word18: 0x0000,
            word30: 0x0000,
            word47: 0x0EEE,
            word50: 0x08EE,
        },
    },
    Phase {
        label: "stage2_column_scroll",
        state: CreditsState {
            stage: 2,
            text_counter: 0x03BA,
            fg_y: 0x003A,
            bg_y: 0x02BD,
            column_scroll: true,
            word0: 0x0000,
            word18: 0x0000,
            word30: 0x0000,
            word47: 0x0EEE,
            word50: 0x08EE,
        },
    },
    Phase {
        label: "stage3_presented",
        state: CreditsState {
            stage: 3,
            text_counter: 0x0480,
            fg_y: 0x0100,
            bg_y: 0x0320,
            column_scroll: true,
            word0: 0x0000,
            word18: 0x0000,
            word30: 0x0000,
            word47: 0x0000,
            word50: 0x08EE,
        },
    },
    Phase {
        label: "ramp_mid",
        state: CreditsState {
            stage: 3,
            text_counter: 0x0480,
            fg_y: 0x0100,
            bg_y: 0x0320,
            column_scroll: true,
            word0: 0x0000,
            word18: 0x0ECC,
            word30: 0x0000,
            word47: 0x0000,
            word50: 0x08EE,
        },
    },
    Phase {
        label: "tone_baseline",
        state: CreditsState {
            stage: 3,
            text_counter: 0x0480,
            fg_y: 0x0100,
            bg_y: 0x0320,
            column_scroll: true,
            word0: 0x0000,
            word18: 0x0EEE,
            word30: 0x0ECC,
            word47: 0x0000,
            word50: 0x08EE,
        },
    },
    Phase {
        label: "tone_rise",
        state: CreditsState {
            stage: 3,
            text_counter: 0x0480,
            fg_y: 0x0100,
            bg_y: 0x0320,
            column_scroll: true,
            word0: 0x0888,
            word18: 0x0EEE,
            word30: 0x0EEE,
            word47: 0x0888,
            word50: 0x0EEE,
        },
    },
    Phase {
        label: "tone_white",
        state: CreditsState {
            stage: 3,
            text_counter: 0x0480,
            fg_y: 0x0100,
            bg_y: 0x0320,
            column_scroll: true,
            word0: 0x0EEE,
            word18: 0x0EEE,
            word30: 0x0EEE,
            word47: 0x0EEE,
            word50: 0x0EEE,
        },
    },
];
