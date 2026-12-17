//! Static capture flags and timing/environment constants for certification.
//!
//! `xvfb_args` and `godot_flags` come straight from `tools/certify_flags.json`
//! so the certification plan and `flake.nix` use the same flags.

use serde_json::{Value, json};

/// Retail ROM filename expected by the oracle regeneration host.
pub const ROM: &str = "Phantasy Star IV (USA).md";

/// Libretro Genesis Plus GX core path passed to the oracle regeneration host.
pub const ORACLE_CORE: &str = "oracle/core/genesis_plus_gx_libretro.so";

/// RAM map table path passed to the oracle regeneration host.
pub const ORACLE_RAM_MAP: &str = "oracle/ram_map.tsv";

/// Comparison binary relative to the repository root, built beside the debug extension.
pub const COMPARE_RELATIVE_PATH: &str = "rust/target/debug/presentation-rmse";

/// The shot hook saves and keeps running; quit this many frames after the last shot.
pub const QUIT_MARGIN: u64 = 30;

/// Software GL under Xvfb renders a few frames a second on a loaded machine
/// (opening-p2 reached tick 3018 of 4580 in 300 s at load 8), so a capture's
/// budget scales with how far it must run instead of a flat cap.
pub const TIMEOUT_BASE_S: u64 = 120;

/// Exact denominator for `TIMEOUT_PER_TICK_S = 0.25` (1/4 second per tick).
pub const TIMEOUT_TICK_DIVISOR: u64 = 4;

/// Seconds Xvfb is given to report its `-displayfd` display number.
pub const XVFB_START_S: u64 = 30;

/// Default capture workers when `--jobs` is omitted, before the Godot slot cap applies.
pub const DEFAULT_JOBS: usize = 3;

/// Retail Mega Drive frame dimensions in pixels.
pub const RETAIL_WIDTH: u32 = 320;
pub const RETAIL_HEIGHT: u32 = 224;

/// Single-capture selectors, never inherited by a launch: its schedule alone
/// names what it captures.
pub const SINGLE_SHOT_ENV_KEYS: [&str; 4] = [
    "PSIV_DEBUG_SHOT",
    "PSIV_DEBUG_SHOT_FRAME",
    "PSIV_DEBUG_SHOT_LAST",
    "PSIV_DEBUG_STATE",
];

/// Caller environment keys stripped before building a Godot launch environment:
/// `XAUTHORITY` (launches target their own Xvfb display), `PSIV_SETTINGS`
/// (scheduled captures must stay verification-neutral so caller viewport/audio
/// preferences never affect certified pixels; see
/// `rust/psiv-shell/src/settings_store.rs`), save inputs and single-shot selectors.
/// A certified pair always starts from its declared fixture in a fresh session.
pub const STRIPPED_INHERITED_ENV_KEYS: [&str; 8] = [
    "XAUTHORITY",
    "PSIV_SETTINGS",
    "PSIV_LOAD_SLOT",
    "PSIV_CAPTURE_SOURCE_SAVE",
    "PSIV_DEBUG_SHOT",
    "PSIV_DEBUG_SHOT_FRAME",
    "PSIV_DEBUG_SHOT_LAST",
    "PSIV_DEBUG_STATE",
];

/// Fixed environment variables applied to every certified Godot launch.
pub const LAUNCH_BASE_ENV: [(&str, &str); 2] = [
    ("LIBGL_ALWAYS_SOFTWARE", "1"),
    ("PSIV_DEBUG_SCENE_TICKS", "1"),
];

/// Launch-owned environment keys that a pair's clone environment must not set.
pub const RESERVED_LAUNCH_ENV_KEYS: [&str; 6] = [
    "DISPLAY",
    "LIBGL_ALWAYS_SOFTWARE",
    "PSIV_DEBUG_SCENE_TICKS",
    "PSIV_SAVE_DIR",
    "PSIV_DEBUG_SHOT_SCHEDULE",
    "PSIV_RUNTIME_PACK",
];

/// Repository-relative path to the single-source Xvfb/Godot flag file.
pub const CERTIFY_FLAGS_PATH: &str = "tools/certify_flags.json";

/// Raw JSON text of `tools/certify_flags.json`, embedded at compile time.
pub const CERTIFY_FLAGS_JSON: &str = include_str!("../../../../tools/certify_flags.json");

/// Xvfb screen arguments and Godot capture flags loaded from `tools/certify_flags.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CertifyFlags {
    /// The Xvfb screen arguments every certified capture runs under; Godot's
    /// own window is the 1280x800 viewport regardless.
    pub xvfb_args: Vec<String>,
    /// Godot CLI flags matching the software-GL X11 capture doctrine in
    /// `docs/scenes/SCENE_PRESENTATION.md`.
    pub godot_flags: Vec<String>,
}

fn string_list(object: &serde_json::Map<String, Value>, key: &str) -> Result<Vec<String>, String> {
    let values = object
        .get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| format!("certify flags missing array `{key}`"))?;
    if values.is_empty() {
        return Err(format!("certify flags `{key}` must not be empty"));
    }
    values
        .iter()
        .map(|entry| {
            entry
                .as_str()
                .filter(|text| !text.is_empty())
                .map(str::to_owned)
                .ok_or_else(|| format!("certify flags `{key}` entries must be non-empty strings"))
        })
        .collect()
}

impl CertifyFlags {
    /// Parse and validate a `certify_flags.json` payload.
    pub fn parse(text: &str) -> Result<Self, String> {
        let value: Value = serde_json::from_str(text)
            .map_err(|error| format!("invalid certify flags JSON: {error}"))?;
        let object = value
            .as_object()
            .ok_or_else(|| "certify flags must be a JSON object".to_owned())?;
        if object.len() != 2
            || !object.contains_key("xvfb_args")
            || !object.contains_key("godot_flags")
        {
            return Err("certify flags must contain only `xvfb_args` and `godot_flags`".to_owned());
        }
        Ok(Self {
            xvfb_args: string_list(object, "xvfb_args")?,
            godot_flags: string_list(object, "godot_flags")?,
        })
    }

    /// Parse the repository's bundled `tools/certify_flags.json`.
    pub fn bundled() -> Result<Self, String> {
        Self::parse(CERTIFY_FLAGS_JSON)
    }

    /// Serialize to the canonical JSON object shape of `tools/certify_flags.json`.
    #[must_use]
    pub fn to_json(&self) -> Value {
        json!({
            "xvfb_args": self.xvfb_args,
            "godot_flags": self.godot_flags,
        })
    }
}
