//! Integration tests for `psiv_native_verify::certification` (#887).
//!
//! Hermetic: no Bevy runtime launch, no oracle host, and no local game assets.

mod bevy;
mod bevy_supervision;
#[cfg(unix)]
#[path = "../support/cargo_artifacts.rs"]
mod cargo_artifacts;
mod cli;
mod grouping;
mod oracle_host;
mod pairs;
mod plan_contract;
#[cfg(target_os = "linux")]
#[expect(dead_code, reason = "shared Linux replay readiness and lock helpers")]
#[path = "../support/replay/mod.rs"]
mod replay;
#[expect(dead_code, reason = "shared checkout test fixture")]
#[path = "../support/checkout.rs"]
mod run_root_common;
#[cfg(target_os = "linux")]
mod self_contained_admission;
#[cfg(target_os = "linux")]
#[path = "signals/helpers.rs"]
mod signal_helpers;
mod verify;

use std::collections::BTreeMap;

use psiv_native_verify::certification::Pair;

pub(crate) const SIX: [&str; 9] = [
    "opening-p1",
    "opening-p2",
    "meeting-rika",
    "anger-tower-barrier",
    "ending-elsydeon",
    "ending-elsydeon-tone",
    "title",
    "battle-0x88",
    "camp-root",
];

pub(crate) const BATTLE: [&str; 8] = [
    "battle-status",
    "battle-status-2",
    "battle-fusion",
    "battle-strip",
    "battle-tech",
    "battle-attack-last-first-mapping",
    "battle-attack-next-mapping",
    "battle-attack-strike",
];

pub(crate) const ENDING_LOOP: [&str; 3] = [
    "ending-tone-loop-before",
    "ending-tone-loop-rise",
    "ending-tone-loop-white",
];

pub(crate) const RYKROS_TONE: [&str; 4] = [
    "rykros-tone-before",
    "rykros-tone-rise",
    "rykros-tone-restore",
    "rykros-tone-after",
];

pub(crate) const EVENT_BATTLE_FIELD: [&str; 5] = [
    "retained-window-press",
    "retained-portrait-press",
    "event-battle-band-first",
    "event-battle-portrait-covered",
    "event-battle-window-covered",
];

pub(crate) const EVENT_BATTLE_ENTRY: [&str; 4] = [
    "event-battle-white-first",
    "event-battle-white-hold",
    "event-battle-fade-first",
    "event-battle-fade-second",
];

pub(crate) const EVENT_BATTLE_SWEEP: [&str; 3] = [
    "event-battle-sweep",
    "event-battle-settled",
    "event-battle-before-roll",
];

pub(crate) const BATTLE_OPENING: [&str; 2] = ["battle-opening-name", "battle-opening-options"];

pub(crate) const ENCOUNTER_ENTRY: [&str; 4] = [
    "encounter-white-first",
    "encounter-white-hold",
    "encounter-fade-first",
    "encounter-fade-second",
];

pub(crate) const ECLIPSE_TORCH: [&str; 12] = [
    "eclipse-torch-white",
    "eclipse-torch-white-2",
    "eclipse-torch-pass1",
    "eclipse-torch-fast-m1",
    "eclipse-torch-med-m1",
    "eclipse-torch-slow-m1",
    "eclipse-torch-fast-last",
    "eclipse-torch-fast-clear",
    "eclipse-torch-med-last",
    "eclipse-torch-med-clear",
    "eclipse-torch-slow-last",
    "eclipse-torch-all-clear",
];

pub(crate) const PREEMPTIVE: [&str; 8] = [
    "preemptive-first",
    "preemptive-grown",
    "preemptive-text",
    "preemptive-text-last",
    "preemptive-close",
    "preemptive-thin",
    "preemptive-options-grow",
    "preemptive-options",
];

pub(crate) fn expected_names() -> Vec<&'static str> {
    let mut names = Vec::with_capacity(72);
    names.extend_from_slice(&SIX[..6]);
    names.extend_from_slice(&ENDING_LOOP);
    names.extend_from_slice(&SIX[6..]);
    names.extend_from_slice(&BATTLE);
    names.extend_from_slice(&[
        "ship-menu",
        "teleport-towns",
        "teleport-message",
        "teleport-close",
        "teleport-close-towns",
        "recovery-flash",
        "rykros-palette-cycle",
    ]);
    names.extend_from_slice(&RYKROS_TONE);
    names.extend_from_slice(&[
        "rykros-portrait",
        "zio-barrier-ramp",
        "retained-window-page",
    ]);
    names.extend_from_slice(&EVENT_BATTLE_FIELD);
    names.extend_from_slice(&EVENT_BATTLE_ENTRY);
    names.extend_from_slice(&EVENT_BATTLE_SWEEP);
    names.extend_from_slice(&BATTLE_OPENING);
    names.extend_from_slice(&ENCOUNTER_ENTRY);
    names.extend_from_slice(&ECLIPSE_TORCH);
    names.extend_from_slice(&PREEMPTIVE);
    names
}

pub(crate) fn env_of(entries: &[(&str, &str)]) -> BTreeMap<String, String> {
    entries
        .iter()
        .map(|&(k, v)| (k.to_owned(), v.to_owned()))
        .collect()
}

pub(crate) fn pair_named(name: &str) -> &'static Pair<'static> {
    psiv_native_verify::certification::find_pair(psiv_native_verify::certification::PAIRS, name)
        .unwrap_or_else(|| panic!("missing pair {name}"))
}

#[cfg(target_os = "linux")]
#[test]
fn psiv_gate_lock_helper() {
    signal_helpers::run_gate_lock_helper_if_requested();
}

#[cfg(target_os = "linux")]
#[test]
fn detached_orphan_helper() {
    signal_helpers::run_detached_orphan_helper_if_requested();
}

#[cfg(target_os = "linux")]
#[test]
fn bevy_pdeathsig_owner_helper() {
    bevy_supervision::run_bevy_pdeathsig_owner_helper_if_requested();
}

#[cfg(target_os = "linux")]
#[test]
fn bevy_multi_capture_helper() {
    bevy_supervision::run_bevy_multi_capture_helper_if_requested();
}
