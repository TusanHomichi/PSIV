//! Static capture timing/environment constants for certification.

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

/// Default capture workers when `--jobs` is omitted, before the capture slot cap applies.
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

/// Caller environment keys rejected in pair clone definitions.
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

/// Launch-owned environment keys that a pair's clone environment must not set.
pub const RESERVED_LAUNCH_ENV_KEYS: [&str; 6] = [
    "DISPLAY",
    "LIBGL_ALWAYS_SOFTWARE",
    "PSIV_DEBUG_SCENE_TICKS",
    "PSIV_SAVE_DIR",
    "PSIV_DEBUG_SHOT_SCHEDULE",
    "PSIV_RUNTIME_PACK",
];
