//! Scheduled host observations. Producers and verifiers use the same wire types.
//!
//! The request tick identifies a capture before that tick's simulation step.
//! The field clock can stop or wrap independently. Title captures have no
//! gameplay state, even when the schedule contains a state path.

use serde::{Deserialize, Serialize};

/// Minimum and default tick for `PSIV_DEBUG_EVENT_FRAME`.
pub const DEFAULT_EVENT_FRAME: u64 = 30;

/// One requested viewport observation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShotScheduleEntry {
    /// One-based host tick.
    pub tick: u64,
    /// Destination of the captured PNG.
    pub shot: String,
    /// Optional destination of the gameplay state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
}

/// The state alongside a scheduled screenshot, in the existing JSON key order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DebugState {
    /// Session battle roster, or an explicit null outside session battles.
    #[serde(deserialize_with = "Option::deserialize")]
    pub battle: Option<Vec<Fighter>>,
    /// Every active beam, including the hidden part of its animation.
    pub beam_draws: Vec<Beam>,
    /// Current column and row.
    pub cell: [u16; 2],
    /// Present character records in slot order.
    pub characters: Vec<Character>,
    /// Palette shadow at capture time.
    pub cram: Palette,
    /// Packed event flags.
    #[serde(with = "fixed")]
    pub event_flags: [u8; 64],
    /// All inventory slots, including empty ones.
    #[serde(with = "fixed")]
    pub inventory: [u8; 40],
    /// Last observed field leader sheet, or zero before a leader is available.
    pub leader_sheet: u8,
    /// Current 16-bit simulation clock.
    pub main_frame_count: u16,
    /// Field map index.
    pub map: u16,
    /// Current meseta balance.
    pub money: u32,
    /// Party slots in their saved representation.
    pub party: [u8; 5],
    /// Whether a scene holds the field.
    pub scene_active: bool,
    /// Scheduled host tick.
    pub tick: u64,
    /// Packed town flags.
    pub town_flags: [u8; 16],
    /// Follower slots whose sprites are visible.
    pub visible_followers: usize,
}

/// Palette state and missing palette requests.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Palette {
    /// Whether the map supplies live CRAM.
    pub live: bool,
    /// Missing addresses in request order.
    pub missing: Vec<u32>,
    /// Palette change counter.
    pub revision: u64,
    /// The four palette lines.
    #[serde(with = "fixed")]
    pub words: [u16; 64],
}

/// Presentation state of one barrier beam.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Beam {
    /// Elapsed simulation ticks.
    pub age: u64,
    /// Map object index.
    pub index: usize,
    /// Visibility on the observed tick.
    pub visible: bool,
}

/// Persistent character values included in a capture.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Character {
    /// Current hit points.
    pub hp: u16,
    /// Character slot.
    pub id: usize,
    /// Remaining uses per skill slot.
    pub skill_uses: [u8; 8],
    /// Status bits.
    pub status: u8,
    /// Current technique points.
    pub tp: u16,
}

/// Snapshot of the battle attributes used in capture comparisons.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fighter {
    /// Whether the fighter is active.
    pub active: bool,
    /// Battle agility.
    pub agility: u8,
    /// Battle attack.
    pub attack: u16,
    /// Battle dexterity.
    pub dexterity: u8,
    /// Current hit points.
    pub hp: u16,
    /// Fighter ID.
    pub id: u8,
    /// Maximum uses per skill slot.
    pub max_skill_uses: [u8; 8],
    /// Display name.
    pub name: String,
    /// Remaining uses per skill slot.
    pub skill_uses: [u8; 8],
    /// Skill IDs in slot order.
    pub skills: [u8; 8],
    /// Status bits.
    pub status: u8,
    /// Current technique points.
    pub tp: u16,
}

// Serde's built-in array implementations stop at 32 elements. Keep the
// larger banks fixed-size on both sides of the JSON boundary.
mod fixed {
    use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error};

    pub fn serialize<T: Serialize, S: Serializer, const N: usize>(
        values: &[T; N],
        s: S,
    ) -> Result<S::Ok, S::Error> {
        values.as_slice().serialize(s)
    }

    pub fn deserialize<'de, T: Deserialize<'de>, D: Deserializer<'de>, const N: usize>(
        d: D,
    ) -> Result<[T; N], D::Error> {
        let values = Vec::<T>::deserialize(d)?;
        values.try_into().map_err(|got: Vec<T>| {
            D::Error::custom(format_args!("expected {N} values, received {}", got.len()))
        })
    }
}

/// Backend and display path recorded by the multi-plane capture host.
pub const BEVY_BACKEND_NAME: &str = "bevy";
/// The host rendered the live game planes into a viewport.
pub const BEVY_LIVE_PLANES_PATH: &str = "live_planes";

/// Required Vulkan graphics backend token in the Bevy host adapter receipt.
pub const BEVY_REQUIRED_ADAPTER_BACKEND: &str = "Vulkan";

/// Required software CPU adapter device type token in the Bevy host receipt.
pub const BEVY_REQUIRED_ADAPTER_DEVICE_TYPE: &str = "Cpu";

/// Strict `adapter` object reported by the coordinated Bevy host receipt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct BevyAdapterReceipt {
    /// Adapter name supplied by the device driver.
    pub name: String,
    /// Graphics API selected by the host.
    pub backend: String,
    /// Device class reported by the graphics API.
    pub device_type: String,
    /// Driver name when available.
    #[serde(default)]
    pub driver: String,
    /// Driver version and additional details when available.
    #[serde(default)]
    pub driver_info: String,
}

impl BevyAdapterReceipt {
    /// Check the identity and rendering policy used for deterministic readbacks.
    pub fn validate_software_vulkan(&self) -> Result<(), String> {
        if self.name.trim().is_empty()
            || [&self.name, &self.driver, &self.driver_info]
                .into_iter()
                .any(|value| value.chars().any(char::is_control))
        {
            return Err("missing or invalid Bevy adapter or driver identity".to_owned());
        }
        if self.backend != BEVY_REQUIRED_ADAPTER_BACKEND {
            return Err(format!(
                "Bevy host adapter.backend {:?} != {:?}",
                self.backend, BEVY_REQUIRED_ADAPTER_BACKEND
            ));
        }
        if self.device_type != BEVY_REQUIRED_ADAPTER_DEVICE_TYPE {
            return Err(format!(
                "Bevy host adapter.device_type {:?} != {:?}",
                self.device_type, BEVY_REQUIRED_ADAPTER_DEVICE_TYPE
            ));
        }
        Ok(())
    }
}

/// One result in request order. A title has an explicit null state path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct CaptureEntryReceipt {
    /// Requested pre-step tick for a schedule, or completed tick for an ending phase or tape observation.
    pub tick: u64,
    /// Path to the published PNG.
    pub shot: String,
    /// Path to the matching gameplay observation or the shared ending phase list.
    #[serde(deserialize_with = "Option::deserialize")]
    pub state: Option<String>,
    /// SHA-256 of the decoded, tightly packed RGB24 pixels.
    pub rgb_sha256: String,
}

/// Which isolated slot supplied a scheduled capture's initial state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct CaptureSave {
    /// Visible slot number, matching PSIV_LOAD_SLOT.
    pub slot: usize,
    /// SHA-256 of the bytes copied into the private slot for this run.
    pub sha256: String,
}

fn present_save<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<CaptureSave>, D::Error> {
    // Use the named-field visitor, not the remote derive’s positional decoder.
    <CaptureSave as Deserialize>::deserialize(d).map(Some)
}

/// Completed capture group. The adapter type stays local to the host or
/// verifier so reading an observation requires no graphics dependency.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct CaptureReceipt<A> {
    /// Renderer used for the entire group.
    pub backend: String,
    /// Display path used to build the viewport.
    pub path: String,
    /// Adapter reported by the graphics driver.
    pub adapter: A,
    /// Absent for normal certification. A fixture recording identifies
    /// its input explicitly and cannot be admitted as a clean boot.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present_save"
    )]
    pub source_save: Option<CaptureSave>,
    /// A record for each scheduled destination.
    pub captures: Vec<CaptureEntryReceipt>,
    /// One viewport readback per distinct requested tick.
    pub readbacks: u64,
}

impl CaptureReceipt<BevyAdapterReceipt> {
    /// Verify the host contract common to certification, endings and tape
    /// observations. A tape can supply a save through its own checked start.
    ///
    /// # Errors
    ///
    /// Rejects a separate scheduled save, a different display path or an
    /// adapter without software Vulkan evidence.
    pub fn validate_live_replay(&self) -> Result<(), String> {
        if self.source_save.is_some() {
            return Err("Bevy proof cannot use a scheduled source save".into());
        }
        if self.backend != BEVY_BACKEND_NAME || self.path != BEVY_LIVE_PLANES_PATH {
            return Err(format!(
                "unexpected Bevy host backend or display path {:?} / {:?}",
                self.backend, self.path
            ));
        }
        self.adapter.validate_software_vulkan()
    }
}

crate::json_objects::json_objects!(
    BevyAdapterReceipt,
    CaptureEntryReceipt,
    CaptureSave,
    CaptureReceipt<A>,
);
