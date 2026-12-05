//! Structural census: a scene's tree ops match the loads in its retail range.
//!
//! `Cutscene_AlysWounded` and `Cutscene_PsycoWand` read Krup Inn F1's tree 5
//! in this port where the cartridge loads `DialogueTree6` first, and the scene
//! faulted the moment its dialogue entry landed on an empty line
//! (`docs/scenes/REVISION_AUDIT.md`). Every one of the four missed loads sat
//! under `if revision>0`, so an op-count test could not see it: the
//! transcriptions had skipped a conditional class.
//!
//! These tests pin the class, not the instance. They re-derive, from the US
//! retail image, how many `move.l #<tree>, d0 / jsr (DialogueTreesToRAM).l`
//! calls each transcribed scene's documented byte range holds, and require the
//! compiled scene's [`SceneOp::SetDialogueTree`] count ([`SceneRefs`]) to be
//! the same number. The image is the authority: the clone's `if revision` text
//! is only the map that found the class.
//!
//! What it covers:
//!
//! - every scene whose documented range holds a tree load, and
//! - every registered scene that has a `SetDialogueTree` op, which must
//!   therefore have a documented range: a scene cannot dodge the census by
//!   losing its byte-range line.
//!
//! The trees themselves are held too: each range's loads name the trees the
//! scene's ops name, as a multiset (a revision branch may load the same tree
//! twice).
//!
//! The ROM is a local input: without it the image tests print a note and
//! pass. The controls at the end show the census reports a dropped op and is
//! sensitive to the range it scans, so a green run means agreement rather
//! than a vacuous pass. That each section's range belongs to its own heading
//! is `documented_ranges.rs`'s `a_section_range_belongs_to_its_section`.

use std::collections::{BTreeMap, BTreeSet};

use super::dialogue_callers_image::rom;
use super::documented_ranges::{Ranges, documented_ranges};
use super::{SCENES, SceneRefs};
use crate::scene::SceneOp;
use crate::scene_runner::Scene;

/// `move.l #<tree>, d0` (`203C` and the four-byte tree) then
/// `jsr (DialogueTreesToRAM).l` at `$53F00`.
const MOVE_L_D0: [u8; 2] = [0x20, 0x3C];
const JSR_DIALOGUE_TREES_TO_RAM: [u8; 6] = [0x4E, 0xB9, 0x00, 0x05, 0x3F, 0x00];
const TREE_LOAD_LEN: usize = MOVE_L_D0.len() + 4 + JSR_DIALOGUE_TREES_TO_RAM.len();

/// Scene name -> its compiled `SetDialogueTree` op count, for every
/// registered scene.
fn registry_tree_ops() -> BTreeMap<&'static str, usize> {
    SCENES
        .iter()
        .map(|scene| (scene.name, tree_ops(scene.ops)))
        .collect()
}

fn tree_ops(ops: &[SceneOp]) -> usize {
    SceneRefs::of(ops).dialogue_trees.len()
}

/// Offsets of the twelve-byte tree-load pattern starting inside
/// `[start, end)` and ending by `end`: positional, so a range that starts
/// inside a load does not find it.
fn tree_load_offsets(rom: &[u8], start: usize, end: usize) -> Vec<usize> {
    (start..end.saturating_sub(TREE_LOAD_LEN - 1).max(start))
        .filter(|&at| {
            rom.get(at..at + TREE_LOAD_LEN).is_some_and(|window| {
                window[..2] == MOVE_L_D0 && window[6..] == JSR_DIALOGUE_TREES_TO_RAM
            })
        })
        .collect()
}

/// Mismatch messages: registry against image, plus the scenes the census
/// cannot see.
fn census(rom: &[u8], registry: &BTreeMap<&str, usize>, ranges: &Ranges) -> Vec<String> {
    let mut problems = Vec::new();
    for (&name, &ops) in registry {
        let counts: BTreeSet<usize> = ranges
            .get(name)
            .into_iter()
            .flatten()
            .map(|&(start, end)| tree_load_offsets(rom, start, end).len())
            .collect();
        match counts.len() {
            0 => {
                if ops > 0 {
                    problems.push(format!(
                        "{name}: registry has {ops} SetDialogueTree op(s) but no documented \
                         retail range to check them against"
                    ));
                }
            }
            1 => {
                let retail = counts.into_iter().next().unwrap();
                if retail != ops {
                    problems.push(format!(
                        "{name}: retail bytes load {retail} dialogue tree(s), registry has {ops} \
                         SetDialogueTree op(s)"
                    ));
                }
            }
            _ => problems.push(format!(
                "{name}: documented ranges disagree on the load count {:?}",
                counts.into_iter().collect::<Vec<_>>()
            )),
        }
    }
    problems
}

/// The trees a range's loads name (the `move.l` immediate), sorted.
fn retail_trees(rom: &[u8], start: usize, end: usize) -> Vec<u32> {
    let mut trees: Vec<u32> = tree_load_offsets(rom, start, end)
        .into_iter()
        .map(|at| u32::from_be_bytes(rom[at + 2..at + 6].try_into().unwrap()))
        .collect();
    trees.sort_unstable();
    trees
}

/// Every documented range whose loads name other trees than the scene's
/// `SetDialogueTree` ops.
fn tree_mismatches(rom: &[u8], scenes: &[(&str, &[SceneOp])], ranges: &Ranges) -> Vec<String> {
    let mut problems = Vec::new();
    for &(name, ops) in scenes {
        let mut ported = SceneRefs::of(ops).dialogue_trees;
        ported.sort_unstable();
        for &(start, end) in ranges.get(name).into_iter().flatten() {
            let retail = retail_trees(rom, start, end);
            if retail != ported {
                problems.push(format!(
                    "{name}: ${start:06X}..${end:06X} loads trees {retail:X?}, the scene sets \
                     {ported:X?}"
                ));
            }
        }
    }
    problems
}

fn scene(name: &str) -> &'static Scene {
    SCENES
        .iter()
        .find(|scene| scene.name == name)
        .unwrap_or_else(|| panic!("{name} is not registered"))
}

#[test]
fn every_scene_matches_the_tree_loads_in_its_retail_bytes() {
    let Some(rom) = rom() else { return };
    let problems = census(rom, &registry_tree_ops(), &documented_ranges());
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn every_scene_sets_the_trees_its_retail_bytes_load() {
    let Some(rom) = rom() else { return };
    let scenes: Vec<_> = SCENES.iter().map(|scene| (scene.name, scene.ops)).collect();
    let problems = tree_mismatches(rom, &scenes, &documented_ranges());
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// Guards the guard: the census must cover the H17 scenes themselves.
#[test]
fn the_scenes_this_test_was_written_for_are_in_the_census() {
    let registry = registry_tree_ops();
    let ranges = documented_ranges();
    for (name, count) in [
        ("Cutscene_AlysWounded", 3),
        ("Cutscene_PsycoWand", 3),
        ("Cutscene_ZioDefeated", 1),
    ] {
        assert!(
            ranges.contains_key(name),
            "{name} has no documented retail range"
        );
        assert_eq!(registry.get(name), Some(&count), "{name}");
    }
}

/// Negative control: `Cutscene_AlysWounded` without its first tree-6 load,
/// exactly as H17 left it out, is reported.
#[test]
fn a_dropped_tree_op_is_reported() {
    let Some(rom) = rom() else { return };
    const TREE_6: u32 = 0x001E_32A0;
    let name = "Cutscene_AlysWounded";
    let mut ops = scene(name).ops.to_vec();
    let first = ops
        .iter()
        .position(|op| matches!(op, SceneOp::SetDialogueTree { rom_addr: TREE_6 }))
        .expect("Cutscene_AlysWounded loads tree 6");
    ops.remove(first);
    let mut registry = registry_tree_ops();
    registry.insert(name, tree_ops(&ops));
    let problems = census(rom, &registry, &documented_ranges());
    let expected = "Cutscene_AlysWounded: retail bytes load 3 dialogue tree(s), registry has 2 \
                    SetDialogueTree op(s)";
    assert!(
        problems.iter().any(|problem| problem == expected),
        "{problems:#?}"
    );
}

/// Negative control: a registered scene with tree ops and no documented
/// range is reported, not skipped.
#[test]
fn a_scene_without_a_range_is_reported() {
    let Some(rom) = rom() else { return };
    let mut ranges = documented_ranges();
    ranges.remove("Cutscene_ZioDefeated");
    let problems = census(rom, &registry_tree_ops(), &ranges);
    assert_eq!(
        problems,
        [
            "Cutscene_ZioDefeated: registry has 1 SetDialogueTree op(s) but no documented retail \
          range to check them against"
        ]
    );
}

/// Negative control: the right number of loads naming the wrong tree (tree 5
/// for tree 6, the H17 fault) is reported.
#[test]
fn a_wrong_tree_is_reported() {
    let Some(rom) = rom() else { return };
    const TREE_6: u32 = 0x001E_32A0;
    let name = "Cutscene_AlysWounded";
    let ops: Vec<SceneOp> = scene(name)
        .ops
        .iter()
        .map(|op| match op {
            SceneOp::SetDialogueTree { rom_addr: TREE_6 } => SceneOp::SetDialogueTree {
                rom_addr: TREE_6 - 1,
            },
            other => other.clone(),
        })
        .collect();
    let ranges = documented_ranges();
    let problems = tree_mismatches(rom, &[(name, &ops)], &ranges);
    assert_eq!(problems.len(), ranges[name].len(), "{problems:#?}");
    assert!(
        problems.iter().all(|problem| problem.contains("1E329F")),
        "{problems:#?}"
    );
    assert!(census(rom, &registry_tree_ops(), &ranges).is_empty());
}

#[test]
fn a_shifted_range_stops_finding_the_load() {
    let Some(rom) = rom() else { return };
    let (start, end) = documented_ranges()["Cutscene_AlysWounded"][0];
    let offsets = tree_load_offsets(rom, start, end);
    assert_eq!(offsets.len(), 3);
    // Six bytes past the first `move.l #<tree>, d0` skips that load whole:
    // the scan is positional, not a loose substring match.
    assert_eq!(tree_load_offsets(rom, offsets[0] + 6, end).len(), 2);
}
