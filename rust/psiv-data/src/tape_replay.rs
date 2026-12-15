//! Shared tape-replay wire contract (`#887`, `#885`).
//!
//! Companion to [`crate::capture`] (scheduled viewport captures): engine-free,
//! integer-only serde schemas shared between replay hosts and verifiers for
//! chapter checkpoints, frame-addressed observations, and non-RSS `native.json`
//! replay reports.
//!
//! Godot-only lifetime/RSS fields and run-root provenance stay outside this module so
//! portable hosts cannot emit or forge Godot-specific claims.

use std::collections::BTreeSet;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

mod graphics;
use crate::capture::{BevyAdapterReceipt, CaptureReceipt};
use crate::json_objects::json_objects;

json_objects!(
    TapeReplayRequest,
    CheckpointSpec,
    ObservationRequest,
    TapeReplayReport,
    CheckpointOutcome,
    ObservationOutcome,
    ReplayEndpoint,
);

/// One controller replay. The supervisor supplies absolute input paths and
/// provisions separate, empty save and report directories for the host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct TapeReplayRequest {
    /// Dense controller input, including its start condition.
    pub tape: PathBuf,
    /// Original save for a CONTINUE tape. Always read only.
    pub from_save: Option<PathBuf>,
    /// Optional independent chapter snapshot for the last gameplay frame.
    pub expect_save: Option<PathBuf>,
    /// Stop at this one-based gameplay frame, or consume the entire tape.
    pub stop_at: Option<u64>,
    /// Replace the specified gameplay input with a neutral pad for a control.
    pub drop_pad_at: Option<u64>,
    /// Zero-based slot whose ordinary in-game SAVE must succeed.
    pub require_save_slot: Option<usize>,
    /// Ordered snapshots taken immediately after their numbered frames.
    pub checkpoints: Vec<CheckpointSpec>,
    /// State observations with an optional image at the same completed frame.
    pub observations: Vec<ObservationRequest>,
}

/// How a replay tape boots the session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TapeStartKind {
    /// Boot a fresh new game through the title screen (`start new-game`).
    NewGame,
    /// Boot a verified source save through Title `CONTINUE` (`start save <fnv64>`).
    Save,
}

/// Terminal or in-progress status recorded under `native.json`'s `result`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReplayResult {
    /// Replay finished and satisfied every host-side assertion.
    Pass,
    /// Replay aborted or failed a host-side assertion.
    Fail,
    /// Intermediate report written before the replay finished.
    Running,
}

/// One declared chapter checkpoint (`{frame, label, expect_save}`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct CheckpointSpec {
    /// One-based gameplay session frame at which slot 0 is snapshotted.
    pub frame: u64,
    /// Unique chapter label (for example `"00-academy"`).
    pub label: String,
    /// Expected save file compared byte-for-byte against live slot 0.
    pub expect_save: PathBuf,
}

/// Validate that `specs` is non-empty, strictly ascending by positive `frame`,
/// has non-empty unique `label`s, and has non-empty `expect_save` paths.
pub fn validate_checkpoints(specs: &[CheckpointSpec]) -> Result<(), String> {
    if specs.is_empty() {
        return Err("checkpoint list must not be empty".to_owned());
    }
    let mut previous_frame = 0u64;
    let mut labels = BTreeSet::new();
    for spec in specs {
        if spec.frame == 0 {
            return Err("checkpoint frame must be a positive integer".to_owned());
        }
        if spec.frame <= previous_frame {
            return Err(format!(
                "checkpoint frame {} must be positive and strictly ascending",
                spec.frame
            ));
        }
        if spec.label.is_empty() {
            return Err("checkpoint label must be a non-empty string".to_owned());
        }
        if !labels.insert(spec.label.as_str()) {
            return Err(format!("duplicate checkpoint label {:?}", spec.label));
        }
        if spec.expect_save.as_os_str().is_empty() {
            return Err(format!(
                "checkpoint {:?} expect_save must be a non-empty string",
                spec.label
            ));
        }
        previous_frame = spec.frame;
    }
    Ok(())
}

/// One recorded chapter checkpoint comparison inside `native.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct CheckpointOutcome {
    /// Chapter label matching the declared [`CheckpointSpec`].
    pub label: String,
    /// One-based gameplay session frame at which slot 0 was compared.
    pub frame: u64,
    /// Elapsed replay time in integer milliseconds since title handoff.
    pub elapsed_ms: u64,
    /// Byte length of the live slot 0 snapshot.
    pub snapshot_bytes: usize,
    /// Byte length of the expected chapter save.
    pub expected_bytes: usize,
    /// Lowercase hex SHA-256 of the live slot 0 snapshot bytes.
    pub snapshot_sha256: String,
    /// Whether the live slot 0 snapshot matched `expect_save` byte-for-byte.
    #[serde(rename = "match")]
    pub matched: bool,
    /// Zero-based offset of the first differing byte when `matched` is false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_differing_byte: Option<u64>,
    /// Path to the dumped divergent slot snapshot when `matched` is false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub divergent_snapshot: Option<String>,
}

/// One validated frame-addressed observation request (`{frame, label, capture?}`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct ObservationRequest {
    /// One-based gameplay session frame at which to observe state.
    pub frame: u64,
    /// Unique safe artifact label (`[A-Za-z0-9_-]+`).
    pub label: String,
    /// Whether a rendered viewport capture is also requested at this frame.
    #[serde(
        default,
        deserialize_with = "requested_capture",
        skip_serializing_if = "Option::is_none"
    )]
    pub capture: Option<bool>,
}

// Absence means no preference. An explicit JSON null must not be interpreted
// as permission to silently drop a capture request.
fn requested_capture<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Option<bool>, D::Error> {
    bool::deserialize(input).map(Some)
}

/// Validate that `requests` is non-empty, has positive non-decreasing frames,
/// and has unique safe artifact labels. PNGs must also fit a 255-byte
/// filename, avoid reserved Windows device names, and remain unique on
/// case-insensitive filesystems.
pub fn validate_observation_requests(requests: &[ObservationRequest]) -> Result<(), String> {
    if requests.is_empty() {
        return Err("observations must be a non-empty JSON array".to_owned());
    }
    let mut previous_frame = 0u64;
    let mut labels = BTreeSet::new();
    let mut captures = BTreeSet::new();
    for request in requests {
        if request.frame == 0 || request.frame < previous_frame {
            return Err("observation frames must be positive ascending integers".to_owned());
        }
        if !is_safe_observation_label(&request.label) || !labels.insert(request.label.as_str()) {
            return Err("observation labels must be unique safe artifact names".to_owned());
        }
        if request.capture == Some(true) {
            if request.label.len() > 255 - ".png".len() {
                return Err("graphics capture filename exceeds 255 bytes".into());
            }
            if is_reserved_windows_device_name(&request.label) {
                return Err("graphics capture filename is a reserved Windows device name".into());
            }
            if !captures.insert(request.label.to_ascii_lowercase()) {
                return Err("graphics capture filenames must differ even ignoring case".into());
            }
        }
        previous_frame = request.frame;
    }
    Ok(())
}

/// One recorded frame-addressed observation inside `native.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct ObservationOutcome {
    /// Label matching the declared [`ObservationRequest`].
    pub label: String,
    /// One-based gameplay session frame at which the observation was taken.
    pub frame: u64,
    /// Read-only gameplay state object containing at least `map` and `cell`.
    pub state: Map<String, Value>,
    /// Optional rendered viewport PNG path when `capture: true` was requested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture: Option<String>,
    /// Lowercase hex SHA-256 of the rendered capture file when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture_file_sha256: Option<String>,
}

impl ObservationOutcome {
    fn position(&self) -> Option<(u16, [u16; 2])> {
        fn word(value: &Value) -> Option<u16> {
            u16::try_from(value.as_u64()?).ok()
        }
        let map = word(self.state.get("map")?)?;
        let [x, y] = self.state.get("cell")?.as_array()?.as_slice() else {
            return None;
        };
        Some((map, [word(x)?, word(y)?]))
    }
}

/// Final field/title/scene coordinates recorded when replay finishes cleanly.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct ReplayEndpoint {
    /// Retail map identifier.
    pub map: u16,
    /// Party column and row on `map`.
    pub cell: [u16; 2],
    /// Whether the title screen is active.
    pub title: bool,
    /// Whether a scripted scene holds the field.
    pub scene: bool,
}

/// Strict, non-RSS `native.json` wire contract emitted by portable replay hosts.
///
/// Godot-only fields (`rss_samples`, `rss_probes`) are
/// intentionally omitted and rejected by `#[serde(deny_unknown_fields)]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct TapeReplayReport {
    /// Path to the replayed tape file.
    pub tape: String,
    /// Replay status (`pass`, `fail`, or `running`).
    pub result: ReplayResult,
    /// Host error diagnostic when `result` is `fail`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Declared boot mode of the tape (`new-game` or `save`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_kind: Option<TapeStartKind>,
    /// Total gameplay pad bytes declared by the tape.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frames_declared: Option<u64>,
    /// Optional prefix frame limit (`--stop-at`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frames_limit: Option<u64>,
    /// Gameplay session frames actually consumed before freeze or failure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frames_consumed: Option<u64>,
    /// Lowercase 16-hex FNV-1a declared for `save` tapes, or `""` for `new-game`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_fnv_hex: Option<String>,
    /// Whether source save bytes were verified against `source_fnv_hex` before copying.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_hash_verified_before_copy: Option<bool>,
    /// Whether the verified source save was copied into `PSIV_SAVE_DIR/slot_1.sram`.
    pub source_copied: bool,
    /// Byte length of the copied source save when `source_copied` is true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_bytes: Option<usize>,
    /// Number of title input press edges driven before entering gameplay.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title_input_edges: Option<u64>,
    /// Host tick observed when the title handed off to gameplay at `consumed == 0`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title_handoff_shell_tick: Option<u64>,
    /// Host tick observed on the first gameplay session frame (`consumed == 1`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_gameplay_shell_tick: Option<u64>,
    /// Session frame count recorded on the first gameplay frame (must be `1`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_gameplay_session_frame: Option<u64>,
    /// Pad byte echoed at gameplay frame 1 (absent on zero-frame tapes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_pad: Option<u8>,
    /// Pad byte echoed at the final gameplay frame (absent on zero-frame tapes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_pad: Option<u8>,
    /// Host tick observed on the final gameplay frame (absent on zero-frame tapes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_shell_tick: Option<u64>,
    /// Number of extra frozen host callbacks verified after replay stop (`>= 2`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post_stop_callbacks_checked: Option<u64>,
    /// Gameplay session frame count observed after the post-stop freeze checks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post_stop_session_frames: Option<u64>,
    /// Ordinary camp `SAVE` write acknowledgements per zero-based save slot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camp_save_acks: Option<[u64; 3]>,
    /// Byte length of the final `slot_1.snapshot.sram` written at stop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_bytes: Option<usize>,
    /// Whether the final snapshot matched `--expect-save` byte-for-byte.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_matches_chapter: Option<bool>,
    /// Final field/title/scene coordinates recorded at clean stop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<ReplayEndpoint>,
    /// Human-readable endpoint summary (`"map M cell [X, Y]"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint_line: Option<String>,
    /// Number of checkpoints declared by `--checkpoints`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoints_declared: Option<usize>,
    /// Recorded chapter checkpoint comparisons in ascending frame order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoints: Option<Vec<CheckpointOutcome>>,
    /// Recorded frame-addressed observations in request order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observations: Option<Vec<ObservationOutcome>>,
    /// Live-plane readbacks for capture requests only, in observation order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graphics: Option<CaptureReceipt<BevyAdapterReceipt>>,
    /// Negative-control pad index overridden to `0x00` when `--drop-pad-at` fired.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dropped_pad_at: Option<u64>,
}

/// One declared checkpoint paired with its preflight expected save SHA-256.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpectedCheckpoint {
    /// Declared checkpoint frame, label, and expected save path.
    pub spec: CheckpointSpec,
    /// Length measured from the same expected save as the digest.
    pub expected_bytes: usize,
    /// Preflight lowercase 64-hex SHA-256 of `spec.expect_save`.
    pub expected_sha256: String,
}

/// Expected non-RSS invariants verified against a passing [`TapeReplayReport`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayReportExpectation {
    /// Expected tape boot mode (`new-game` or `save`).
    pub start_kind: TapeStartKind,
    /// Total gameplay pad frames declared by the tape.
    pub frames_declared: u64,
    /// Optional prefix frame limit (`--stop-at`).
    pub frames_limit: Option<u64>,
    /// Expected lowercase 16-hex FNV-1a for `save` tapes, or `None` for `new-game`.
    pub source_fnv_hex: Option<String>,
    /// Expected pad byte at gameplay frame 1 when effective frame count > 0.
    pub first_pad: Option<u8>,
    /// Expected pad byte at the final gameplay frame when effective frame count > 0.
    pub last_pad: Option<u8>,
    /// Whether `--expect-save` required `snapshot_matches_chapter == Some(true)`.
    pub expect_chapter_snapshot: bool,
    /// Optional zero-based save slot that must record at least one camp `SAVE` ack.
    pub require_camp_save_slot: Option<usize>,
    /// Optional expected endpoint retail map ID.
    pub expect_map: Option<u16>,
    /// Optional expected endpoint party `[col, row]`.
    pub expect_cell: Option<[u16; 2]>,
    /// Declared checkpoints with preflight expected save digests, in order.
    pub checkpoints: Vec<ExpectedCheckpoint>,
    /// Declared frame-addressed observations, in order.
    pub observations: Vec<ObservationRequest>,
}

impl TapeReplayReport {
    /// Decode untrusted host bytes. The kit parser rejects duplicate keys
    /// recursively, including inside the otherwise open observation state.
    ///
    /// # Errors
    ///
    /// Returns a diagnostic for invalid UTF-8, ambiguous JSON or a report
    /// outside the replay schema. Check the decoded evidence with
    /// [`Self::validate_pass`] before accepting a passing report.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        let text = std::str::from_utf8(bytes).map_err(|error| error.to_string())?;
        kit_diag::from_str(text).map_err(|issue| issue.message)
    }

    /// Whether the report acknowledged at least one ordinary camp `SAVE` into slot 1.
    #[must_use]
    pub fn ordinary_save_acknowledged(&self) -> bool {
        self.camp_save_acks.is_some_and(|acks| acks[0] > 0)
    }

    /// Whether the report proved source-save verification prior to isolated copy.
    #[must_use]
    pub fn source_save_verified(&self) -> bool {
        self.source_hash_verified_before_copy == Some(true) && self.source_copied
    }

    /// Validate every portable passing invariant against `expected`.
    ///
    /// Fails closed on non-pass status, forged errors or dropped pads, missing
    /// or mismatched start/frame/handoff/freeze fields, wrong first/last pad,
    /// missing camp `SAVE` acks, endpoint mismatch, or missing, reordered,
    /// mismatched, or wrong-hash checkpoint/observation outcomes.
    pub fn validate_pass(&self, expected: &ReplayReportExpectation) -> Result<(), String> {
        self.validate_gameplay(expected)?;
        self.validate_graphics()
    }

    /// Check the input clock, saves, endpoint and requested observation rows.
    /// The caller still has to verify the backend's graphics and actual files.
    /// Bevy consumers should use [`Self::validate_pass`] for live-plane evidence.
    ///
    /// # Errors
    /// Returns an error if the reported gameplay or addressable observations
    /// disagree with the independently supplied expectation.
    pub fn validate_gameplay(&self, expected: &ReplayReportExpectation) -> Result<(), String> {
        if self.result != ReplayResult::Pass {
            return Err(format!(
                "replay report result is {:?}, not pass",
                self.result
            ));
        }
        if self.error.is_some() {
            return Err("passing replay report must not include an error".to_owned());
        }
        if self.dropped_pad_at.is_some() {
            return Err("passing replay report must not record dropped_pad_at".to_owned());
        }
        if self.tape.is_empty() {
            return Err("replay report tape path must not be empty".to_owned());
        }

        let target_frames = match expected.frames_limit {
            Some(limit) => {
                if limit == 0 || limit > expected.frames_declared {
                    return Err(format!(
                        "frames_limit {limit} must be within 1..={}",
                        expected.frames_declared
                    ));
                }
                limit
            }
            None => expected.frames_declared,
        };

        self.validate_start_and_source(expected)?;
        self.validate_frames_and_pads(expected, target_frames)?;
        self.validate_save_and_endpoint(expected)?;
        self.validate_checkpoints(expected, target_frames)?;
        self.validate_observation_rows(&expected.observations)
    }

    fn validate_start_and_source(&self, expected: &ReplayReportExpectation) -> Result<(), String> {
        if self.start_kind != Some(expected.start_kind) {
            return Err(format!(
                "report start_kind {:?} != expected {:?}",
                self.start_kind, expected.start_kind
            ));
        }
        match expected.start_kind {
            TapeStartKind::NewGame => {
                if expected.source_fnv_hex.is_some() {
                    return Err("new-game expectation must not set source_fnv_hex".to_owned());
                }
                if self.source_fnv_hex.as_deref() != Some("") {
                    return Err(format!(
                        "new-game report source_fnv_hex must be empty string, got {:?}",
                        self.source_fnv_hex
                    ));
                }
                if self.source_copied
                    || self.source_hash_verified_before_copy.is_some()
                    || self.source_bytes.is_some()
                {
                    return Err("new-game report must not claim a copied source save".to_owned());
                }
            }
            TapeStartKind::Save => {
                let want_fnv = expected
                    .source_fnv_hex
                    .as_deref()
                    .filter(|hex| is_lowercase_hex(hex, 16))
                    .ok_or_else(|| {
                        "save-start expectation requires 16-char lowercase hex source_fnv_hex"
                            .to_owned()
                    })?;
                if self.source_fnv_hex.as_deref() != Some(want_fnv) {
                    return Err(format!(
                        "report source_fnv_hex {:?} != expected {want_fnv:?}",
                        self.source_fnv_hex
                    ));
                }
                if !self.source_save_verified() {
                    return Err(
                        "save-start report must verify source hash before copy and copy source"
                            .to_owned(),
                    );
                }
                if self.source_bytes.is_none_or(|bytes| bytes == 0) {
                    return Err("save-start report must record positive source_bytes".to_owned());
                }
            }
        }
        Ok(())
    }

    fn validate_frames_and_pads(
        &self,
        expected: &ReplayReportExpectation,
        target_frames: u64,
    ) -> Result<(), String> {
        if self.frames_declared != Some(expected.frames_declared) {
            return Err(format!(
                "report frames_declared {:?} != expected {}",
                self.frames_declared, expected.frames_declared
            ));
        }
        if self.frames_limit != expected.frames_limit {
            return Err(format!(
                "report frames_limit {:?} != expected {:?}",
                self.frames_limit, expected.frames_limit
            ));
        }
        if self.frames_consumed != Some(target_frames) {
            return Err(format!(
                "report frames_consumed {:?} != expected {target_frames}",
                self.frames_consumed
            ));
        }
        let handoff = self
            .title_handoff_shell_tick
            .ok_or_else(|| "report missing title_handoff_shell_tick".to_owned())?;

        // A pressed title button is always released on the following tick.
        // The last press can itself hand off, so odd ticks round up.
        if self
            .title_input_edges
            .is_none_or(|edges| edges == 0 || edges > handoff.div_ceil(2))
        {
            return Err(format!(
                "invalid title_input_edges {:?} by handoff tick {handoff}",
                self.title_input_edges
            ));
        }

        if target_frames == 0 {
            if expected.first_pad.is_some() || expected.last_pad.is_some() {
                return Err("zero-frame expectation must not require gameplay pads".to_owned());
            }
            if self.first_gameplay_shell_tick.is_some()
                || self.first_gameplay_session_frame.is_some()
                || self.first_pad.is_some()
                || self.last_pad.is_some()
                || self.stop_shell_tick.is_some()
            {
                return Err(
                    "zero-frame report must not record gameplay tick or pad boundaries".to_owned(),
                );
            }
        } else {
            if self.first_gameplay_session_frame != Some(1) {
                return Err(format!(
                    "report first_gameplay_session_frame {:?} != Some(1)",
                    self.first_gameplay_session_frame
                ));
            }
            let first_tick = self
                .first_gameplay_shell_tick
                .ok_or_else(|| "report missing first_gameplay_shell_tick".to_owned())?;
            if Some(first_tick) != handoff.checked_add(1) {
                return Err(format!(
                    "first_gameplay_shell_tick {first_tick} did not immediately follow \
                     title_handoff_shell_tick {handoff}"
                ));
            }
            let stop_tick = self
                .stop_shell_tick
                .ok_or_else(|| "report missing stop_shell_tick".to_owned())?;
            let expected_stop_tick = first_tick
                .checked_add(target_frames - 1)
                .ok_or_else(|| "stop_shell_tick expectation overflow".to_owned())?;
            if stop_tick != expected_stop_tick {
                return Err(format!(
                    "report stop_shell_tick {stop_tick} incompatible with \
                     first_gameplay_shell_tick {first_tick} and {target_frames} frames"
                ));
            }
            let first_pad = self
                .first_pad
                .ok_or_else(|| "report missing first_pad".to_owned())?;
            let last_pad = self
                .last_pad
                .ok_or_else(|| "report missing last_pad".to_owned())?;
            if target_frames == 1 && first_pad != last_pad {
                return Err(format!(
                    "single-frame report first_pad {first_pad:#04x} != last_pad {last_pad:#04x}"
                ));
            }
            if let Some(want_first) = expected.first_pad
                && first_pad != want_first
            {
                return Err(format!(
                    "report first_pad {first_pad:#04x} != expected {want_first:#04x}"
                ));
            }
            if let Some(want_last) = expected.last_pad
                && last_pad != want_last
            {
                return Err(format!(
                    "report last_pad {last_pad:#04x} != expected {want_last:#04x}"
                ));
            }
        }

        if self.post_stop_callbacks_checked.is_none_or(|n| n < 2) {
            return Err(format!(
                "report post_stop_callbacks_checked {:?} must be at least 2",
                self.post_stop_callbacks_checked
            ));
        }
        if self.post_stop_session_frames != Some(target_frames) {
            return Err(format!(
                "report post_stop_session_frames {:?} != expected {target_frames}",
                self.post_stop_session_frames
            ));
        }
        Ok(())
    }

    fn validate_save_and_endpoint(&self, expected: &ReplayReportExpectation) -> Result<(), String> {
        let acks = self
            .camp_save_acks
            .ok_or_else(|| "report missing camp_save_acks".to_owned())?;
        // Each observed session frame can acknowledge at most one slot.
        // Subtract from the verified length to catch overflowing counts too.
        acks.into_iter()
            .try_fold(self.frames_consumed.unwrap_or(0), u64::checked_sub)
            .ok_or_else(|| "SAVE acknowledgements exceed the gameplay frame count".to_owned())?;
        if let Some(slot) = expected.require_camp_save_slot {
            if slot >= acks.len() {
                return Err(format!("required camp save slot {slot} out of range"));
            }
            if acks[slot] == 0 {
                return Err(format!(
                    "ordinary camp SAVE acknowledgement absent for slot {}",
                    slot + 1
                ));
            }
        }
        if self.snapshot_bytes.is_none_or(|bytes| bytes == 0) {
            return Err("report must record positive snapshot_bytes".to_owned());
        }
        if self.snapshot_matches_chapter != expected.expect_chapter_snapshot.then_some(true) {
            return Err("snapshot comparison does not match the requested verification".to_owned());
        }
        let endpoint = self
            .endpoint
            .as_ref()
            .ok_or_else(|| "report missing endpoint".to_owned())?;
        if endpoint.title {
            return Err("passing replay report cannot end on the title screen".to_owned());
        }
        if let Some(want_map) = expected.expect_map
            && endpoint.map != want_map
        {
            return Err(format!(
                "endpoint map {} != expected {want_map}",
                endpoint.map
            ));
        }
        if let Some(want_cell) = expected.expect_cell
            && endpoint.cell != want_cell
        {
            return Err(format!(
                "endpoint cell {:?} != expected {want_cell:?}",
                endpoint.cell
            ));
        }
        if self.endpoint_line.as_deref().is_none_or(str::is_empty) {
            return Err("report missing non-empty endpoint_line".to_owned());
        }
        Ok(())
    }

    fn validate_checkpoints(
        &self,
        expected: &ReplayReportExpectation,
        target_frames: u64,
    ) -> Result<(), String> {
        if expected.checkpoints.is_empty() {
            if self.checkpoints_declared.is_some() || self.checkpoints.is_some() {
                return Err("report recorded unexpected checkpoints".to_owned());
            }
            return Ok(());
        }
        let specs: Vec<CheckpointSpec> = expected
            .checkpoints
            .iter()
            .map(|entry| entry.spec.clone())
            .collect();
        validate_checkpoints(&specs)?;
        if let Some(last) = specs.last()
            && last.frame > target_frames
        {
            return Err(format!(
                "expected checkpoint {:?} frame {} exceeds replay frame count {target_frames}",
                last.label, last.frame
            ));
        }
        if self.checkpoints_declared != Some(expected.checkpoints.len()) {
            return Err(format!(
                "report checkpoints_declared {:?} != expected {}",
                self.checkpoints_declared,
                expected.checkpoints.len()
            ));
        }
        let actual = self
            .checkpoints
            .as_ref()
            .ok_or_else(|| "report missing checkpoints array".to_owned())?;
        if actual.len() != expected.checkpoints.len() {
            return Err(format!(
                "report checkpoints length {} != expected {}",
                actual.len(),
                expected.checkpoints.len()
            ));
        }
        let mut previous_elapsed = 0u64;
        for (got, want) in actual.iter().zip(&expected.checkpoints) {
            if !is_lowercase_hex(&want.expected_sha256, 64) {
                return Err(format!(
                    "expected checkpoint {:?} hash is not 64-char lowercase hex",
                    want.spec.label
                ));
            }
            if got.label != want.spec.label || got.frame != want.spec.frame {
                return Err(format!(
                    "checkpoint mismatch or reordering: got ({:?}, {}), expected ({:?}, {})",
                    got.label, got.frame, want.spec.label, want.spec.frame
                ));
            }
            if !got.matched {
                return Err(format!(
                    "checkpoint {:?} at frame {} did not match",
                    got.label, got.frame
                ));
            }
            if want.expected_bytes == 0
                || got.snapshot_bytes != want.expected_bytes
                || got.expected_bytes != want.expected_bytes
            {
                return Err(format!(
                    "checkpoint {:?} lengths {}/{} disagree with the {}-byte reference",
                    got.label, got.snapshot_bytes, got.expected_bytes, want.expected_bytes
                ));
            }
            if got.frame == target_frames && Some(got.snapshot_bytes) != self.snapshot_bytes {
                return Err("final checkpoint and snapshot lengths differ".to_owned());
            }
            if !is_lowercase_hex(&got.snapshot_sha256, 64)
                || got.snapshot_sha256 != want.expected_sha256
            {
                return Err(format!(
                    "checkpoint {:?} snapshot_sha256 {:?} != expected {:?}",
                    got.label, got.snapshot_sha256, want.expected_sha256
                ));
            }
            if got.first_differing_byte.is_some() || got.divergent_snapshot.is_some() {
                return Err(format!(
                    "passing checkpoint {:?} must not carry divergence fields",
                    got.label
                ));
            }
            if got.elapsed_ms < previous_elapsed {
                return Err(format!(
                    "checkpoint {:?} elapsed_ms {} decreased below {previous_elapsed}",
                    got.label, got.elapsed_ms
                ));
            }
            previous_elapsed = got.elapsed_ms;
        }
        Ok(())
    }

    /// Check the requested observations against the completed replay clock,
    /// endpoint, and any live-plane readback records. Presentation comparators
    /// can repeat this check on the verified report without reopening saves.
    /// This alone does not certify the underlying replay.
    ///
    /// # Errors
    /// Returns an error if state, captures or frame addresses disagree.
    pub fn validate_observation_evidence(
        &self,
        requests: &[ObservationRequest],
    ) -> Result<(), String> {
        self.validate_observation_rows(requests)?;
        self.validate_graphics()
    }

    fn validate_observation_rows(&self, requests: &[ObservationRequest]) -> Result<(), String> {
        let target_frames = self.frames_consumed.ok_or("missing replay frame count")?;
        if requests.is_empty() {
            if self.observations.is_some() {
                return Err("report recorded unexpected observations".to_owned());
            }
            return Ok(());
        }
        validate_observation_requests(requests)?;
        if let Some(last) = requests.last()
            && last.frame > target_frames
        {
            return Err(format!(
                "expected observation {:?} frame {} exceeds replay frame count {target_frames}",
                last.label, last.frame
            ));
        }
        let actual = self
            .observations
            .as_ref()
            .ok_or_else(|| "report missing observations array".to_owned())?;
        if actual.len() != requests.len() {
            return Err(format!(
                "report observations length {} != expected {}",
                actual.len(),
                requests.len()
            ));
        }
        for pair in actual.windows(2) {
            if pair[0].frame == pair[1].frame && pair[0].state != pair[1].state {
                return Err(format!("observations disagree at frame {}", pair[0].frame));
            }
        }
        for (got, want) in actual.iter().zip(requests) {
            if got.label != want.label || got.frame != want.frame {
                return Err(format!(
                    "observation mismatch or reordering: got ({:?}, {}), expected ({:?}, {})",
                    got.label, got.frame, want.label, want.frame
                ));
            }
            let position = got
                .position()
                .ok_or_else(|| format!("observation {:?} has an invalid map or cell", got.label))?;
            let tick = self
                .title_handoff_shell_tick
                .and_then(|handoff| handoff.checked_add(got.frame))
                .ok_or_else(|| "observation tick overflow".to_owned())?;
            if got.state.get("tick").and_then(Value::as_u64) != Some(tick) {
                return Err(format!(
                    "observation {:?} must record tick {tick}",
                    got.label
                ));
            }
            let scene = got
                .state
                .get("scene_active")
                .and_then(Value::as_bool)
                .ok_or_else(|| format!("observation {:?} has no scene flag", got.label))?;
            if got.frame == target_frames
                && self
                    .endpoint
                    .is_none_or(|end| (end.map, end.cell) != position || end.scene != scene)
            {
                return Err(format!(
                    "observation {:?} disagrees with final state",
                    got.label
                ));
            }
            if want.capture == Some(true) {
                if got.capture.as_deref().is_none_or(str::is_empty) {
                    return Err(format!("observation {:?} missing capture path", got.label));
                }
                if got
                    .capture_file_sha256
                    .as_deref()
                    .is_none_or(|hash| !is_lowercase_hex(hash, 64))
                {
                    return Err(format!(
                        "observation {:?} missing valid capture_file_sha256",
                        got.label
                    ));
                }
            } else if got.capture.is_some() || got.capture_file_sha256.is_some() {
                return Err(format!(
                    "observation {:?} recorded capture metadata when capture was not requested",
                    got.label
                ));
            }
        }
        Ok(())
    }
}

fn is_safe_observation_label(label: &str) -> bool {
    !label.is_empty()
        && label
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

fn is_reserved_windows_device_name(label: &str) -> bool {
    let upper = label.to_ascii_uppercase();
    matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || matches!(
            upper
                .strip_prefix("COM")
                .or_else(|| upper.strip_prefix("LPT")),
            Some("1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9")
        )
}

/// True when `text` is exactly `expected_len` lowercase ASCII hex characters.
#[must_use]
pub const fn is_lowercase_hex(text: &str, expected_len: usize) -> bool {
    let bytes = text.as_bytes();
    if bytes.len() != expected_len {
        return false;
    }
    let mut index = 0;
    while index < expected_len {
        if !matches!(bytes[index], b'0'..=b'9' | b'a'..=b'f') {
            return false;
        }
        index += 1;
    }
    true
}

#[cfg(test)]
mod tests;
