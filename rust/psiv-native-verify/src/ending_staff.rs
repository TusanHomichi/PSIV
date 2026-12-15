//! Ending staff observation and comparison contracts. The launcher only runs
//! the oracle, Godot and psiv-compare; this module owns their acceptance.

use serde_json::Value;

use crate::ending_shared::{ENDING_PATCHES, Ending, Frame};
use crate::{Result, number, require};

const REGION: [u64; 4] = [24, 64, 256, 88];
const TAPE: &str = "oracle/tapes/47_ending_staff.tape";
const WHITE: &str = "779f77ad9bb3403f7714ccd9996486fa80fa41c4165bce2d6596afc57844f94d";

pub(crate) struct Pair {
    label: &'static str,
    frame: u64,
    digest: &'static str,
    word: u64,
}

const PAIRS: [Pair; 6] = [
    Pair {
        label: "before",
        frame: 42503,
        digest: WHITE,
        word: 0xEEE,
    },
    Pair {
        label: "fall",
        frame: 42525,
        digest: "805c7aaa712e730d6eee66a4d31f6cad1927ea3df32bff087cf09062c64b945f",
        word: 0x888,
    },
    Pair {
        label: "dark",
        frame: 42555,
        digest: "0baa1fbd6c9ce8a7db30ce57b22d69bb07eee13e7fd8811e3226e49a79d193a6",
        word: 0x222,
    },
    Pair {
        label: "rise",
        frame: 42945,
        digest: "75a610dbc87ff7760c47fe2254fd33c6a551fbf9d989945bcaed2657b54aa6dc",
        word: 0xAAA,
    },
    Pair {
        label: "after",
        frame: 42963,
        digest: WHITE,
        word: 0xEEE,
    },
    Pair {
        label: "cleared",
        frame: 42966,
        digest: WHITE,
        word: 0xEEE,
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

/// The staff roll's palette fade: each phase's CRAM word 47, the roll
/// visible until it clears.
fn phase(index: usize, row: &Value, pair: &Pair) -> Result<()> {
    require(
        number(&row["word47"]) == Some(pair.word),
        "staff observation has the wrong CRAM word",
    )?;
    require(
        row["visible"].as_bool() == Some(index < 5),
        "staff visibility does not match its phase",
    )
}

const INPUTS: [&str; 5] = [
    "Phantasy Star IV (USA).md",
    TAPE,
    "runtime-pack/dialogue/font.png",
    "runtime-pack/dialogue/trees.json",
    "oracle/core/genesis_plus_gx_libretro.so",
];

pub(crate) const STAFF: Ending<'static, Pair> = Ending {
    kind: "staff",
    count: "six",
    output_env: "PSIV_STAFF_OUTPUT",
    quit_after: 45_200,
    driver: "tools/native/native_ending_staff.gd",
    tape: TAPE,
    patches: ENDING_PATCHES,
    region: REGION,
    pairs: &PAIRS,
    control_label: "cleared",
    control_frame: 42525,
    control: "missing-transfer",
    control_key: "missing_transfer_control",
    inputs: &INPUTS,
    phase,
};

#[cfg(test)]
mod tests;
