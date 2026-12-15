//! Ending staff observation and comparison contracts. The launcher only runs
//! the oracle, Godot and psiv-compare; this module owns their acceptance.

use psiv_data::ending::{STAFF_PHASES, StaffState};
use serde_json::Value;

use crate::ending_shared::{ENDING_PATCHES, Ending, PinnedPhase};
use crate::{Result, number, require};

const REGION: [u64; 4] = [24, 64, 256, 88];
const TAPE: &str = "oracle/tapes/47_ending_staff.tape";
const WHITE: &str = "779f77ad9bb3403f7714ccd9996486fa80fa41c4165bce2d6596afc57844f94d";

pub(crate) type Pair = PinnedPhase<StaffState>;

const PAIRS: [Pair; 6] = [
    Pair {
        phase: STAFF_PHASES[0],
        frame: 42503,
        digest: WHITE,
    },
    Pair {
        phase: STAFF_PHASES[1],
        frame: 42525,
        digest: "805c7aaa712e730d6eee66a4d31f6cad1927ea3df32bff087cf09062c64b945f",
    },
    Pair {
        phase: STAFF_PHASES[2],
        frame: 42555,
        digest: "0baa1fbd6c9ce8a7db30ce57b22d69bb07eee13e7fd8811e3226e49a79d193a6",
    },
    Pair {
        phase: STAFF_PHASES[3],
        frame: 42945,
        digest: "75a610dbc87ff7760c47fe2254fd33c6a551fbf9d989945bcaed2657b54aa6dc",
    },
    Pair {
        phase: STAFF_PHASES[4],
        frame: 42963,
        digest: WHITE,
    },
    Pair {
        phase: STAFF_PHASES[5],
        frame: 42966,
        digest: WHITE,
    },
];

/// The staff roll's palette fade: each phase's CRAM word 47, the roll
/// visible until it clears.
fn phase(_: usize, row: &Value, pair: &Pair) -> Result<()> {
    require(
        number(&row["word47"]) == Some(u64::from(pair.phase.state.word47)),
        "staff observation has the wrong CRAM word",
    )?;
    require(
        row["visible"].as_bool() == Some(pair.phase.state.visible),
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
