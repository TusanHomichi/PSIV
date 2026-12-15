//! Ending credits observation and comparison contracts (`#641`, `#642`, `#635`).
//! The launcher only runs the oracle, Godot and `psiv-compare`; this module
//! owns oracle identities, observation ordering/state and acceptance.

use serde_json::Value;

use crate::ending_shared::{ENDING_PATCHES, Ending, Frame};
use crate::{Result, number, require};

/// Full retail 320×224 screen (both Plane A and Plane B + backdrop).
const REGION: [u64; 4] = [0, 0, 320, 224];
const TAPE: &str = "oracle/tapes/48_ending_credits.tape";
const WHITE: &str = "779f77ad9bb3403f7714ccd9996486fa80fa41c4165bce2d6596afc57844f94d";

pub(crate) struct Pair {
    label: &'static str,
    frame: u64,
    digest: &'static str,
    stage: u64,
    text_counter: u64,
    fg_y: u64,
    bg_y: u64,
    column_scroll: bool,
    word0: u64,
    word18: u64,
    word30: u64,
    word47: u64,
    word50: u64,
}

const PAIRS: [Pair; 8] = [
    Pair {
        label: "stage1_entry",
        frame: 43275,
        digest: "16aa7e80efed7643f68ec804fbd75d09e40b288a3a66cd607bd00690aae30842",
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
    Pair {
        label: "stage1_scroll",
        frame: 46000,
        digest: "64fb0478588cd8933419ab1f830717bb7da07047734a38339af177255e81a59f",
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
    Pair {
        label: "stage2_column_scroll",
        frame: 51421,
        digest: "16ee8f1aad71b8f9af226c1bc8189159212c32eab26922bb7ca23396ca3e5257",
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
    Pair {
        label: "stage3_presented",
        frame: 53108,
        digest: "fbec21470844ebf9e39b8f12b08995bdb512dd7c2fdd4636c149b722067f3e34",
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
    Pair {
        label: "ramp_mid",
        frame: 53157,
        digest: "8cb343288115f997e5255b4392f8f7ed3c32c9e5880a4be50496df6b1973fb18",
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
    Pair {
        label: "tone_baseline",
        frame: 53216,
        digest: "6ca8d437689efa30d2eeb772c3987fde9f83d2d5992e0d846cfa71f1af6c595c",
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
    Pair {
        label: "tone_rise",
        frame: 53230,
        digest: "2c649024605eccd9515d9808446e0627b27eb6f260995dd4ba1efe148f86d585",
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
    Pair {
        label: "tone_white",
        frame: 53242,
        digest: WHITE,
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
];

impl Frame for Pair {
    fn label(&self) -> &str {
        self.label
    }
    fn frame(&self) -> u64 {
        self.frame
    }
    fn digest(&self) -> &str {
        self.digest
    }
}

/// Each credits phase's stage, scroll state and CRAM words.
fn phase(_: usize, row: &Value, pair: &Pair) -> Result<()> {
    require(
        number(&row["stage"]) == Some(pair.stage)
            && number(&row["text_counter"]) == Some(pair.text_counter)
            && number(&row["fg_y"]) == Some(pair.fg_y)
            && number(&row["bg_y"]) == Some(pair.bg_y)
            && row["column_scroll"].as_bool() == Some(pair.column_scroll),
        &format!("credits {} state does not match its phase", pair.label),
    )?;
    require(
        number(&row["word0"]) == Some(pair.word0)
            && number(&row["word18"]) == Some(pair.word18)
            && number(&row["word30"]) == Some(pair.word30)
            && number(&row["word47"]) == Some(pair.word47)
            && number(&row["word50"]) == Some(pair.word50),
        &format!("credits {} has the wrong CRAM words", pair.label),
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
