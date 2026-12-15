//! Ending credits observation and comparison contracts (`#641`, `#642`, `#635`).
//! The launcher only runs the oracle, Godot and `psiv-compare`; this module
//! owns oracle identities, observation ordering/state and acceptance.

use psiv_data::ending::{CREDITS_PHASES, CreditsState};
use serde_json::Value;

use crate::ending_shared::{ENDING_PATCHES, Ending, Frame, PinnedPhase};
use crate::{Result, number, require};

/// Full retail 320×224 screen (both Plane A and Plane B + backdrop).
const REGION: [u64; 4] = [0, 0, 320, 224];
const TAPE: &str = "oracle/tapes/48_ending_credits.tape";
const WHITE: &str = "779f77ad9bb3403f7714ccd9996486fa80fa41c4165bce2d6596afc57844f94d";

pub(crate) type Pair = PinnedPhase<CreditsState>;

const PAIRS: [Pair; 8] = [
    Pair {
        phase: CREDITS_PHASES[0],
        frame: 43275,
        digest: "16aa7e80efed7643f68ec804fbd75d09e40b288a3a66cd607bd00690aae30842",
    },
    Pair {
        phase: CREDITS_PHASES[1],
        frame: 46000,
        digest: "64fb0478588cd8933419ab1f830717bb7da07047734a38339af177255e81a59f",
    },
    Pair {
        phase: CREDITS_PHASES[2],
        frame: 51421,
        digest: "16ee8f1aad71b8f9af226c1bc8189159212c32eab26922bb7ca23396ca3e5257",
    },
    Pair {
        phase: CREDITS_PHASES[3],
        frame: 53108,
        digest: "fbec21470844ebf9e39b8f12b08995bdb512dd7c2fdd4636c149b722067f3e34",
    },
    Pair {
        phase: CREDITS_PHASES[4],
        frame: 53157,
        digest: "8cb343288115f997e5255b4392f8f7ed3c32c9e5880a4be50496df6b1973fb18",
    },
    Pair {
        phase: CREDITS_PHASES[5],
        frame: 53216,
        digest: "6ca8d437689efa30d2eeb772c3987fde9f83d2d5992e0d846cfa71f1af6c595c",
    },
    Pair {
        phase: CREDITS_PHASES[6],
        frame: 53230,
        digest: "2c649024605eccd9515d9808446e0627b27eb6f260995dd4ba1efe148f86d585",
    },
    Pair {
        phase: CREDITS_PHASES[7],
        frame: 53242,
        digest: WHITE,
    },
];

/// Each credits phase's stage, scroll state and CRAM words.
fn phase(_: usize, row: &Value, pair: &Pair) -> Result<()> {
    require(
        number(&row["stage"]) == Some(u64::from(pair.phase.state.stage))
            && number(&row["text_counter"]) == Some(u64::from(pair.phase.state.text_counter))
            && number(&row["fg_y"]) == Some(u64::from(pair.phase.state.fg_y))
            && number(&row["bg_y"]) == Some(u64::from(pair.phase.state.bg_y))
            && row["column_scroll"].as_bool() == Some(pair.phase.state.column_scroll),
        &format!("credits {} state does not match its phase", pair.label()),
    )?;
    require(
        number(&row["word0"]) == Some(u64::from(pair.phase.state.word0))
            && number(&row["word18"]) == Some(u64::from(pair.phase.state.word18))
            && number(&row["word30"]) == Some(u64::from(pair.phase.state.word30))
            && number(&row["word47"]) == Some(u64::from(pair.phase.state.word47))
            && number(&row["word50"]) == Some(u64::from(pair.phase.state.word50)),
        &format!("credits {} has the wrong CRAM words", pair.label()),
    )
}

const INPUTS: [&str; 5] = [
    "Phantasy Star IV (USA).md",
    TAPE,
    "runtime-pack/presentation/credits.json",
    "runtime-pack/dialogue/font.png",
    "oracle/core/genesis_plus_gx_libretro.so",
];

pub(crate) const CREDITS: Ending<'static, Pair> = Ending {
    kind: "credits",
    count: "eight",
    output_env: "PSIV_CREDITS_OUTPUT",
    quit_after: 62_200,
    driver: "tools/native/native_ending_credits.gd",
    tape: TAPE,
    patches: ENDING_PATCHES,
    region: REGION,
    pairs: &PAIRS,
    control_label: "tone_baseline",
    control_frame: 53230,
    control: "untoned-baseline",
    control_key: "untoned_baseline_control",
    inputs: &INPUTS,
    phase,
};

#[cfg(test)]
mod tests;
