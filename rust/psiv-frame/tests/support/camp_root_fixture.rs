//! Shared fixture constants and session builder for certify's `camp-root` pair
//! (tape 22, frame 7675, map `$13`, `PSIV_DEBUG_CAMP=1`).

use psiv_core::StepFrames;
use psiv_data::{BattleFiles, GameData, PackOverlay};
use psiv_runtime::{Session, camp_fixture};

/// The shell opens the camp at tick 30 (`debug_hooks_tick`,
/// `psiv-godot/src/debug.rs`).
pub const CAMP_TICK: u32 = 30;
/// The pair's clone tick.
pub const SHOT_TICK: u32 = 60;
/// `main_frame_count` in certify's state dump for the pair at `SHOT_TICK`
/// (`camp-root-state.json`).
pub const NATIVE_MAIN_FRAME_COUNT: u16 = 59;
/// The receipt's map and settled camera (`docs/scenes/SCENE_PRESENTATION.md`,
/// "Camp root idle").
pub const MAP: u16 = 0x13;
pub const CAMERA: (i32, i32) = (0x258, 0xE8);
/// The pair's oracle frame and its pinned PNG and decoded RGB24 digests.
pub const ORACLE_FRAME: &str = "oracle/frames/frame_7675.png";
pub const ORACLE_FRAME_NUMBER: u64 = 7675;
pub const ORACLE_SHA256: &str = "9bf283d9f48b4c0d959eb297ca0b1a997b62f227385ec25cae921e078ceaeca0";
pub const ORACLE_RGB_SHA256: &str =
    "c0ddb501df6eea8b5c93aaba01e190c9640f87118b5a86f521bcea7cff01c097";

/// Builds the `PSIV_DEBUG_CAMP=1` fixture session with mounted battle records
/// (required for roster and numeric windows in the camp snapshot).
pub fn camp_fixture_session(data: GameData, overlay: &PackOverlay) -> Session {
    let mut session = camp_fixture(data, StepFrames::default()).expect("the camp fixture builds");
    let files = BattleFiles::load_overlay(overlay).expect("the mounted battle records");
    session
        .enable_battles(&files)
        .expect("install the battle records");
    session
}
