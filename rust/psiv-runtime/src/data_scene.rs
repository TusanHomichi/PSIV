//! Bridge between `psiv-data`'s serialized scene DTOs and `psiv-core`'s
//! [`SceneOp`] runner, with load-time structural and pack cross-reference
//! validation (#793, `F-03`).
//!
//! Compiles a [`DataSceneProgram`] into an owned `Arc<[SceneOp]>`, runs
//! `psiv-core`'s structural validator, and cross-checks map IDs, dialogue
//! trees/entries, map NPC bounds, live chunk patch references, items, sounds,
//! panels, and battle formations against the loaded pack so malformed scene
//! data fails closed at load time (with spanned diagnostics when source spans
//! are available).

mod lower;

use std::collections::{BTreeSet, VecDeque};
use std::fmt;
use std::sync::Arc;

use psiv_core::{
    ActorRef, CameraSubject, DialogueSource, EventIndex, SceneOp, SceneValidationError,
    validate_scene_ops,
};
use psiv_data::{
    BattleFiles, DataSceneError, DataSceneProgram, Diagnostic, GameData, MapId, MapRecord,
    SourceSpan, ValidationReport, suggest_closest,
};

use lower::convert_op;

/// Why a data-defined scene failed to load or validate against the active pack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DataSceneLoadError {
    /// Wire envelope or JSON parsing failed in `psiv-data`.
    Envelope(DataSceneError),
    /// Core structural or operand validation failed in `psiv-core`.
    Validation(SceneValidationError),
    /// A reference to pack metadata (map, dialogue tree/entry, NPC, chunk,
    /// item, sound, panel, or formation) could not be resolved against the
    /// loaded pack.
    PackCrossRef {
        /// Offending instruction index, or `None` for program-header metadata.
        op_index: Option<usize>,
        /// Human-readable description of the unresolved or out-of-range reference.
        reason: String,
    },
}

impl DataSceneLoadError {
    fn pack_header(reason: impl Into<String>) -> Self {
        Self::PackCrossRef {
            op_index: None,
            reason: reason.into(),
        }
    }

    fn pack_op(op_index: usize, reason: impl Into<String>) -> Self {
        Self::PackCrossRef {
            op_index: Some(op_index),
            reason: reason.into(),
        }
    }
}

impl fmt::Display for DataSceneLoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Envelope(err) => err.fmt(f),
            Self::Validation(err) => err.fmt(f),
            Self::PackCrossRef {
                op_index: Some(index),
                reason,
            } => write!(f, "scene op {index}: {reason}"),
            Self::PackCrossRef {
                op_index: None,
                reason,
            } => write!(f, "scene header: {reason}"),
        }
    }
}

impl std::error::Error for DataSceneLoadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Envelope(err) => Some(err),
            Self::Validation(err) => Some(err),
            Self::PackCrossRef { .. } => None,
        }
    }
}

impl From<DataSceneError> for DataSceneLoadError {
    fn from(err: DataSceneError) -> Self {
        Self::Envelope(err)
    }
}

impl From<SceneValidationError> for DataSceneLoadError {
    fn from(err: SceneValidationError) -> Self {
        Self::Validation(err)
    }
}

/// A validated, runtime-ready scene compiled from a [`DataSceneProgram`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledDataScene {
    /// Human-readable scene identifier for diagnostics.
    pub name: String,
    /// Event index this scene handles (existing retail override or new id).
    pub event: EventIndex,
    /// Validated `psiv-core` op buffer executed by [`psiv_core::SceneRunner`].
    pub ops: Arc<[SceneOp]>,
}

/// Parses, translates, and validates a JSON data-defined scene against `data`.
pub fn compile_data_scene_json(
    json: &str,
    data: &GameData,
) -> Result<CompiledDataScene, DataSceneLoadError> {
    let program = DataSceneProgram::from_json(json)?;
    compile_data_scene(&program, data)
}

/// Translates and validates a [`DataSceneProgram`] against `data`.
///
/// Validation runs in two fail-closed stages:
/// 1. `psiv_core::validate_scene_ops` checks jump/skip bounds, flag banks,
///    party/character ranges, animation durations, and non-empty slices.
/// 2. Pack cross-reference validation checks `target_map`, `LoadMap`,
///    `SkipUnlessMap`, `SetDialogueTree`, `SetDialogueTreeById`, `RunDialogue`,
///    `PlaySound`, `SetSavedMusic`, `PanelCreate`, map-scoped NPC indices, and
///    map chunk patch coordinates/atlas IDs against `data`.
pub fn compile_data_scene(
    program: &DataSceneProgram,
    data: &GameData,
) -> Result<CompiledDataScene, DataSceneLoadError> {
    compile_data_scene_with_battle(program, data, None)
}

/// Like [`compile_data_scene`], additionally cross-checking `StartBattle`,
/// `AddItem`, and `RemoveItem` against `battle` when supplied.
pub fn compile_data_scene_with_battle(
    program: &DataSceneProgram,
    data: &GameData,
    battle: Option<&BattleFiles>,
) -> Result<CompiledDataScene, DataSceneLoadError> {
    if program.format_version != psiv_data::DATA_SCENE_FORMAT_VERSION {
        return Err(DataSceneLoadError::Envelope(
            DataSceneError::UnsupportedFormatVersion {
                found: program.format_version,
                expected: psiv_data::DATA_SCENE_FORMAT_VERSION,
            },
        ));
    }
    if program.name.trim().is_empty() {
        return Err(DataSceneLoadError::Envelope(DataSceneError::EmptyName));
    }

    let ops: Vec<SceneOp> = program.ops.iter().map(convert_op).collect();
    validate_scene_ops(&ops)?;
    validate_pack_cross_refs(program, &ops, data, battle)?;

    Ok(CompiledDataScene {
        name: program.name.clone(),
        event: EventIndex(program.event_id),
        ops: Arc::from(ops),
    })
}

/// Runs multi-error structural and pack cross-reference validation on `program`,
/// attaching `<file>:<line>:<col>` spans from `op_spans` (when supplied) and
/// closest-match hints for unresolved references.
#[must_use]
pub fn validate_data_scene_with_spans(
    program: &DataSceneProgram,
    op_spans: Option<&[Option<SourceSpan>]>,
    data: &GameData,
    battle: Option<&BattleFiles>,
) -> ValidationReport {
    let mut report = ValidationReport::new();
    let span_for = |op_idx: Option<usize>| -> Option<SourceSpan> {
        let idx = op_idx?;
        op_spans.and_then(|spans| spans.get(idx)).cloned().flatten()
    };

    if program.format_version != psiv_data::DATA_SCENE_FORMAT_VERSION {
        report.push(Diagnostic::error(
            "scene.bad_version",
            format!(
                "unsupported data scene format_version {} (expected {})",
                program.format_version,
                psiv_data::DATA_SCENE_FORMAT_VERSION
            ),
        ));
    }
    if program.name.trim().is_empty() {
        report.push(Diagnostic::error(
            "scene.empty_name",
            "data scene name must not be empty",
        ));
    }

    let ops: Vec<SceneOp> = program.ops.iter().map(convert_op).collect();
    if let Err(err) = validate_scene_ops(&ops) {
        report.push(
            Diagnostic::error("scene.core_validation", err.to_string())
                .with_optional_span(span_for(Some(err.op_index))),
        );
    }

    let issues = collect_pack_cross_ref_issues(program, &ops, data, battle);
    for issue in issues {
        report.push(
            Diagnostic::error(issue.code, issue.reason)
                .with_optional_span(span_for(issue.op_index))
                .with_optional_hint(issue.hint),
        );
    }

    report
}

struct CrossRefIssue {
    op_index: Option<usize>,
    code: &'static str,
    reason: String,
    hint: Option<String>,
}

impl CrossRefIssue {
    fn header(code: &'static str, reason: impl Into<String>, hint: Option<String>) -> Self {
        Self {
            op_index: None,
            code,
            reason: reason.into(),
            hint,
        }
    }

    fn op(
        op_index: usize,
        code: &'static str,
        reason: impl Into<String>,
        hint: Option<String>,
    ) -> Self {
        Self {
            op_index: Some(op_index),
            code,
            reason: reason.into(),
            hint,
        }
    }

    fn into_load_error(self) -> DataSceneLoadError {
        match self.op_index {
            Some(idx) => DataSceneLoadError::pack_op(idx, self.reason),
            None => DataSceneLoadError::pack_header(self.reason),
        }
    }
}

fn validate_pack_cross_refs(
    program: &DataSceneProgram,
    ops: &[SceneOp],
    data: &GameData,
    battle: Option<&BattleFiles>,
) -> Result<(), DataSceneLoadError> {
    let issues = collect_pack_cross_ref_issues(program, ops, data, battle);
    if let Some(first) = issues.into_iter().next() {
        return Err(first.into_load_error());
    }
    Ok(())
}

fn collect_pack_cross_ref_issues(
    program: &DataSceneProgram,
    ops: &[SceneOp],
    data: &GameData,
    battle: Option<&BattleFiles>,
) -> Vec<CrossRefIssue> {
    let mut issues = Vec::new();
    let (init_map, init_tree) = if let Some(map_id) = program.target_map {
        if let Some(record) = data.map(MapId(map_id)) {
            (Some(map_id), Some(record.dialogue_tree))
        } else {
            issues.push(CrossRefIssue::header(
                "scene.unknown_map",
                format!("target_map 0x{map_id:03X} is not packed in GameData"),
                suggest_map_hint(map_id, data),
            ));
            (None, None)
        }
    } else {
        (None, None)
    };

    let dialogue = data.dialogue();
    let sound = data.sound();
    let has_sound = !sound.is_empty();
    let has_music = sound.music_records().next().is_some();
    let has_panels = data.scene_palettes().has_panels();

    // First verify context-independent pack references across every op (including
    // dead/unreachable code) so malformed map, tree, item, sound, panel, or
    // formation IDs always fail closed.
    for (index, op) in ops.iter().enumerate() {
        match op {
            SceneOp::LoadMap { map, .. } => {
                if data.map(MapId(*map)).is_none() {
                    issues.push(CrossRefIssue::op(
                        index,
                        "scene.unknown_map",
                        format!("LoadMap target 0x{map:03X} is not packed in GameData"),
                        suggest_map_hint(*map, data),
                    ));
                }
            }
            SceneOp::SkipUnlessMap { maps, .. } => {
                for &map_id in maps.as_ref() {
                    if !data.knows(MapId(map_id)) {
                        issues.push(CrossRefIssue::op(
                            index,
                            "scene.unknown_map",
                            format!("SkipUnlessMap map 0x{map_id:03X} is unknown to GameData"),
                            suggest_map_hint(map_id, data),
                        ));
                    }
                }
            }
            SceneOp::SetDialogueTree(rom_addr) => {
                if let Some(pack) = dialogue.as_deref()
                    && !pack
                        .trees
                        .trees
                        .iter()
                        .any(|tree| tree.rom_address() == Some(*rom_addr))
                {
                    issues.push(CrossRefIssue::op(
                        index,
                        "scene.unknown_dialogue_tree",
                        format!(
                            "SetDialogueTree ROM address 0x{rom_addr:06X} matches no dialogue tree in pack"
                        ),
                        None,
                    ));
                }
            }
            SceneOp::SetDialogueTreeById(tree_id) => {
                if let Some(pack) = dialogue.as_deref()
                    && pack.tree(*tree_id).is_none()
                {
                    issues.push(CrossRefIssue::op(
                        index,
                        "scene.unknown_dialogue_tree",
                        format!(
                            "SetDialogueTreeById tree {tree_id} does not exist in dialogue/trees.json"
                        ),
                        suggest_tree_hint(*tree_id, pack),
                    ));
                }
            }
            SceneOp::PlaySound(id) if has_sound => {
                let is_driver_cmd = (0xFB..=0xFE).contains(id);
                if !is_driver_cmd && sound.music(*id).is_none() && sound.sfx(*id).is_none() {
                    issues.push(CrossRefIssue::op(
                        index,
                        "scene.unknown_sound",
                        format!(
                            "PlaySound id 0x{id:02X} ({id}) does not exist in sound/music.json or sound/sfx.json"
                        ),
                        suggest_sound_hint(*id, sound),
                    ));
                }
            }
            SceneOp::SetSavedMusic(id) if has_music => {
                if *id != 0 && sound.music(*id).is_none() {
                    issues.push(CrossRefIssue::op(
                        index,
                        "scene.unknown_sound",
                        format!(
                            "SetSavedMusic id 0x{id:02X} ({id}) does not exist in sound/music.json"
                        ),
                        suggest_music_hint(*id, sound),
                    ));
                }
            }
            SceneOp::PanelCreate(id) if has_panels => {
                if data.scene_palettes().panel(*id).is_none() {
                    issues.push(CrossRefIssue::op(
                        index,
                        "scene.unknown_panel",
                        format!(
                            "PanelCreate id 0x{id:03X} ({id}) does not exist in presentation/panels.json"
                        ),
                        suggest_panel_hint(*id, data),
                    ));
                }
            }
            SceneOp::StartBattle(battle_idx) => {
                if let Some(bf) = battle {
                    let exists = bf
                        .formations
                        .boss_formations
                        .iter()
                        .any(|f| f.event_battle_index == Some(*battle_idx))
                        || bf
                            .formations
                            .formations
                            .iter()
                            .any(|f| f.id == Some(*battle_idx));
                    if !exists {
                        issues.push(CrossRefIssue::op(
                            index,
                            "scene.unknown_battle",
                            format!(
                                "StartBattle index {battle_idx} matches no formation or boss formation in battle/formations.json"
                            ),
                            suggest_battle_hint(*battle_idx, bf),
                        ));
                    }
                }
            }
            SceneOp::AddItem { item } => {
                if let Some(bf) = battle
                    && bf.equipment.item(*item).is_none()
                {
                    issues.push(CrossRefIssue::op(
                        index,
                        "scene.unknown_item",
                        format!("AddItem id {item} does not exist in battle/equipment.json"),
                        suggest_item_hint(*item, bf),
                    ));
                }
            }
            SceneOp::RemoveItem { item } => {
                if let Some(bf) = battle
                    && bf.equipment.item(*item).is_none()
                {
                    issues.push(CrossRefIssue::op(
                        index,
                        "scene.unknown_item",
                        format!("RemoveItem id {item} does not exist in battle/equipment.json"),
                        suggest_item_hint(*item, bf),
                    ));
                }
            }
            _ => {}
        }
    }

    // Track reachable `(op_index, current_map, active_tree)` states across all
    // control-flow edges so branch-dependent `LoadMap` / `SetDialogueTree` ops
    // cannot mask an invalid NPC, chunk, or dialogue reference on another path.
    let mut visited: BTreeSet<(usize, Option<u16>, Option<u8>)> = BTreeSet::new();
    let mut queue: VecDeque<(usize, Option<u16>, Option<u8>)> = VecDeque::new();
    let start = (0, init_map, init_tree);
    visited.insert(start);
    queue.push_back(start);
    let mut seen_context_errors: BTreeSet<(usize, String)> = BTreeSet::new();

    while let Some((index, current_map, active_tree)) = queue.pop_front() {
        if index >= ops.len() {
            continue;
        }
        let op = &ops[index];
        let (next_map, next_tree) = match validate_op_in_context(
            index,
            op,
            current_map,
            active_tree,
            data,
            dialogue.as_deref(),
        ) {
            Ok(next) => next,
            Err(issue) => {
                if seen_context_errors.insert((index, issue.reason.clone())) {
                    issues.push(issue);
                }
                (current_map, active_tree)
            }
        };

        let mut push = |target: usize, map: Option<u16>, tree: Option<u8>| {
            if target < ops.len() && visited.insert((target, map, tree)) {
                queue.push_back((target, map, tree));
            }
        };

        match op {
            SceneOp::Return(_) | SceneOp::End => {}
            SceneOp::Jump(to) => push(*to, next_map, next_tree),
            SceneOp::SkipOps { count } => {
                push(index + 1 + usize::from(*count), next_map, next_tree);
            }
            SceneOp::BranchDialogueEnd { if_ended } => {
                push(index + 1, next_map, next_tree);
                push(*if_ended, next_map, next_tree);
            }
            SceneOp::BranchFlag {
                if_set, if_clear, ..
            } => {
                push(*if_set, next_map, next_tree);
                push(*if_clear, next_map, next_tree);
            }
            SceneOp::ModState(op) => match op.as_ref() {
                psiv_core::ModStateOp::BranchFlag {
                    if_set, if_clear, ..
                } => {
                    push(*if_set, next_map, next_tree);
                    push(*if_clear, next_map, next_tree);
                }
                psiv_core::ModStateOp::BranchVar {
                    if_true, if_false, ..
                } => {
                    push(*if_true, next_map, next_tree);
                    push(*if_false, next_map, next_tree);
                }
                _ => push(index + 1, next_map, next_tree),
            },
            SceneOp::BranchChoice { if_yes, if_no } => {
                push(*if_yes, next_map, next_tree);
                push(*if_no, next_map, next_tree);
            }
            SceneOp::BranchIfAligned {
                if_aligned, if_not, ..
            } => {
                push(*if_aligned, next_map, next_tree);
                push(*if_not, next_map, next_tree);
            }
            SceneOp::BranchIfActorGreater {
                if_greater, if_not, ..
            } => {
                push(*if_greater, next_map, next_tree);
                push(*if_not, next_map, next_tree);
            }
            SceneOp::BranchIfActorCoord {
                if_true, if_false, ..
            } => {
                push(*if_true, next_map, next_tree);
                push(*if_false, next_map, next_tree);
            }
            SceneOp::BranchIfSavedDialogueByte {
                if_equal, if_not, ..
            } => {
                push(*if_equal, next_map, next_tree);
                push(*if_not, next_map, next_tree);
            }
            SceneOp::BranchIfVehicle {
                if_mounted,
                if_on_foot,
            } => {
                push(*if_mounted, next_map, next_tree);
                push(*if_on_foot, next_map, next_tree);
            }
            SceneOp::BranchIfMoneyBelow {
                if_below, if_not, ..
            } => {
                push(*if_below, next_map, next_tree);
                push(*if_not, next_map, next_tree);
            }
            SceneOp::BranchIfInventoryFull { if_full, if_not } => {
                push(*if_full, next_map, next_tree);
                push(*if_not, next_map, next_tree);
            }
            SceneOp::BranchIfPartyMember {
                if_present,
                if_absent,
                ..
            } => {
                push(*if_present, next_map, next_tree);
                push(*if_absent, next_map, next_tree);
            }
            SceneOp::BranchOnRngLow2 { targets } => {
                for &target in targets {
                    push(target, next_map, next_tree);
                }
            }
            SceneOp::SkipUnlessMap { maps, skip } => {
                if let Some(m) = current_map {
                    if maps.as_ref().contains(&m) {
                        push(index + 1, next_map, next_tree);
                    } else {
                        push(index + 1 + usize::from(*skip), next_map, next_tree);
                    }
                } else {
                    for &map_id in maps.as_ref() {
                        let tree =
                            next_tree.or_else(|| data.map(MapId(map_id)).map(|r| r.dialogue_tree));
                        push(index + 1, Some(map_id), tree);
                    }
                    push(index + 1 + usize::from(*skip), next_map, next_tree);
                }
            }
            SceneOp::DestinationMenu { cancel_skip, .. } => {
                push(index + 1, next_map, next_tree);
                push(index + 1 + usize::from(*cancel_skip), next_map, next_tree);
            }
            _ => push(index + 1, next_map, next_tree),
        }
    }

    issues
}

fn validate_op_in_context(
    index: usize,
    op: &SceneOp,
    current_map: Option<u16>,
    active_tree: Option<u8>,
    data: &GameData,
    dialogue: Option<&psiv_data::DialogueSet>,
) -> Result<(Option<u16>, Option<u8>), CrossRefIssue> {
    let mut next_map = current_map;
    let mut next_tree = active_tree;
    let map_record = current_map.and_then(|id| data.map(MapId(id)));

    match op {
        SceneOp::LoadMap { map, .. } => {
            if let Some(record) = data.map(MapId(*map)) {
                next_map = Some(*map);
                next_tree = Some(record.dialogue_tree);
            } else {
                next_map = None;
                next_tree = None;
            }
        }
        SceneOp::CommitDestination => {
            next_map = None;
            next_tree = None;
        }
        SceneOp::SetDialogueTree(rom_addr) => {
            if let Some(pack) = dialogue {
                next_tree = pack
                    .trees
                    .trees
                    .iter()
                    .find(|tree| tree.rom_address() == Some(*rom_addr))
                    .map(|tree| tree.tree);
            }
        }
        SceneOp::SetDialogueTreeById(tree_id) => {
            if let Some(pack) = dialogue {
                next_tree = pack.tree(*tree_id).map(|tree| tree.tree);
            } else {
                next_tree = Some(*tree_id);
            }
        }
        SceneOp::RunDialogue { source, .. } => match source {
            DialogueSource::Entry(entry_id) => {
                check_dialogue_entry(index, "RunDialogue", entry_id.0, dialogue, active_tree)?;
            }
            DialogueSource::NpcDialogueId(actor) => {
                check_npc_actor(index, *actor, map_record)?;
            }
            DialogueSource::System(_) => {}
        },
        SceneOp::DespawnNpc { npc_index, count } => {
            let record = require_map_record(index, "DespawnNpc", map_record)?;
            let end = npc_index.checked_add(*count);
            if !end.is_some_and(|e| e <= record.npcs.len()) {
                return Err(CrossRefIssue::op(
                    index,
                    "scene.npc_out_of_bounds",
                    format!(
                        "DespawnNpc range {}..+{} exceeds map 0x{:03X} NPC count {}",
                        npc_index,
                        count,
                        record.id.0,
                        record.npcs.len()
                    ),
                    None,
                ));
            }
        }
        SceneOp::SetNpcDialogue {
            npc_index,
            dialogue_id,
        } => {
            check_npc_index(index, *npc_index, map_record)?;
            check_dialogue_entry(index, "SetNpcDialogue", *dialogue_id, dialogue, active_tree)?;
        }
        SceneOp::PromoteNpcToChar { npc, .. } => {
            check_npc_index(index, *npc, map_record)?;
        }
        SceneOp::DriftNpcs { drifts, .. } => {
            for drift in drifts.as_ref() {
                check_npc_index(index, drift.npc, map_record)?;
            }
        }
        SceneOp::WriteMapChunks { chunks } => {
            let record = require_map_record(index, "WriteMapChunks", map_record)?;
            for &(x, y, chunk_id) in chunks.as_ref() {
                if x >= record.dimensions.width_chunks || y >= record.dimensions.height_chunks {
                    return Err(CrossRefIssue::op(
                        index,
                        "scene.chunk_out_of_bounds",
                        format!(
                            "WriteMapChunks coordinate ({x},{y}) is outside map 0x{:03X} ({}x{} chunks)",
                            record.id.0,
                            record.dimensions.width_chunks,
                            record.dimensions.height_chunks
                        ),
                        None,
                    ));
                }
                check_patch_chunk(index, record, Some((x, y)), chunk_id)?;
            }
        }
        SceneOp::WriteActorMapChunks { actor, chunks } => {
            check_npc_actor(index, *actor, map_record)?;
            let record = require_map_record(index, "WriteActorMapChunks", map_record)?;
            for &(_, _, chunk_id) in chunks.as_ref() {
                check_patch_chunk(index, record, None, chunk_id)?;
            }
        }
        SceneOp::RestoreMapChunks { chunks } => {
            let record = require_map_record(index, "RestoreMapChunks", map_record)?;
            for &(x, y, _) in chunks.as_ref() {
                if x >= record.dimensions.width_chunks || y >= record.dimensions.height_chunks {
                    return Err(CrossRefIssue::op(
                        index,
                        "scene.chunk_out_of_bounds",
                        format!(
                            "RestoreMapChunks coordinate ({x},{y}) is outside map 0x{:03X} ({}x{} chunks)",
                            record.id.0,
                            record.dimensions.width_chunks,
                            record.dimensions.height_chunks
                        ),
                        None,
                    ));
                }
            }
        }
        SceneOp::PanCamera { subject, .. } => match *subject {
            CameraSubject::At { .. } => {}
            CameraSubject::Actor(actor)
            | CameraSubject::ActorX { actor, .. }
            | CameraSubject::ActorShifted { actor, .. } => {
                check_npc_actor(index, actor, map_record)?;
            }
        },
        SceneOp::BranchIfAligned { a, b, .. } | SceneOp::BranchIfActorGreater { a, b, .. } => {
            check_npc_actor(index, *a, map_record)?;
            check_npc_actor(index, *b, map_record)?;
        }
        SceneOp::FaceOppositeOf { actor, of } => {
            check_npc_actor(index, *actor, map_record)?;
            check_npc_actor(index, *of, map_record)?;
        }
        SceneOp::MoveActorToActor { actor, target, .. }
        | SceneOp::MoveActorToActorAxis { actor, target, .. } => {
            check_npc_actor(index, *actor, map_record)?;
            check_npc_actor(index, *target, map_record)?;
        }
        SceneOp::BranchIfActorCoord { actor, .. }
        | SceneOp::MoveActor { actor, .. }
        | SceneOp::MoveActorTo { actor, .. }
        | SceneOp::MoveActorOffset { actor, .. }
        | SceneOp::MoveActorCommand { actor, .. }
        | SceneOp::PlaceActor { actor, .. }
        | SceneOp::SetActorDest { actor, .. }
        | SceneOp::MoveObjectStatic { actor, .. }
        | SceneOp::Face { actor, .. }
        | SceneOp::SetActorAnimation { actor, .. }
        | SceneOp::WaitForActor { actor }
        | SceneOp::SetArtTile { actor, .. } => {
            check_npc_actor(index, *actor, map_record)?;
        }
        _ => {}
    }

    Ok((next_map, next_tree))
}

fn check_npc_actor(
    op_index: usize,
    actor: ActorRef,
    map_record: Option<&MapRecord>,
) -> Result<(), CrossRefIssue> {
    if let ActorRef::Npc(npc_index) = actor {
        check_npc_index(op_index, npc_index, map_record)?;
    }
    Ok(())
}

fn require_map_record<'a>(
    op_index: usize,
    op_name: &str,
    map_record: Option<&'a MapRecord>,
) -> Result<&'a MapRecord, CrossRefIssue> {
    map_record.ok_or_else(|| {
        CrossRefIssue::op(
            op_index,
            "scene.missing_map_context",
            format!(
                "{op_name} requires a resolved map context (target_map, LoadMap, or SkipUnlessMap)"
            ),
            None,
        )
    })
}

fn check_dialogue_entry(
    op_index: usize,
    op_name: &str,
    entry_id: u16,
    dialogue: Option<&psiv_data::DialogueSet>,
    active_tree: Option<u8>,
) -> Result<(), CrossRefIssue> {
    let Some(pack) = dialogue else {
        return Ok(());
    };
    let Some(tree_num) = active_tree else {
        return Err(CrossRefIssue::op(
            op_index,
            "scene.missing_dialogue_tree",
            format!("{op_name} entry 0x{entry_id:02X} requires a resolved dialogue tree"),
            None,
        ));
    };
    if pack.entry(tree_num, entry_id).is_none() {
        return Err(CrossRefIssue::op(
            op_index,
            "scene.unknown_dialogue_entry",
            format!("{op_name} entry 0x{entry_id:02X} does not exist in dialogue tree {tree_num}"),
            None,
        ));
    }
    Ok(())
}

fn check_npc_index(
    op_index: usize,
    npc_index: usize,
    map_record: Option<&MapRecord>,
) -> Result<(), CrossRefIssue> {
    let record = require_map_record(op_index, &format!("NPC index {npc_index}"), map_record)?;
    if npc_index >= record.npcs.len() {
        return Err(CrossRefIssue::op(
            op_index,
            "scene.npc_out_of_bounds",
            format!(
                "NPC index {npc_index} exceeds map 0x{:03X} NPC count {}",
                record.id.0,
                record.npcs.len()
            ),
            None,
        ));
    }
    Ok(())
}

fn check_patch_chunk(
    op_index: usize,
    record: &MapRecord,
    at: Option<(u32, u32)>,
    chunk_id: u16,
) -> Result<(), CrossRefIssue> {
    let Some(atlas) = record.patch_tiles.as_ref() else {
        return Err(CrossRefIssue::op(
            op_index,
            "scene.missing_patch_atlas",
            format!(
                "chunk write 0x{chunk_id:02X} requires a patch_tiles atlas on map 0x{:03X}",
                record.id.0
            ),
            None,
        ));
    };
    let in_atlas = atlas
        .tiles
        .iter()
        .any(|tile| tile.chunk_id == Some(chunk_id));
    let in_overworld = record.overworld_patches.as_ref().is_some_and(|patches| {
        patches.iter().flat_map(|patch| &patch.tiles).any(|entry| {
            entry.collision_chunk_id == chunk_id
                && at.is_none_or(|(x, y)| entry.chunk_x == x && entry.chunk_y == y)
        })
    });
    if !in_atlas && !in_overworld {
        return Err(CrossRefIssue::op(
            op_index,
            "scene.unknown_chunk_id",
            format!(
                "chunk id 0x{chunk_id:02X} is absent from map 0x{:03X}'s patch atlas",
                record.id.0
            ),
            None,
        ));
    }
    Ok(())
}

fn suggest_closest_id(needle: &str, candidates: &[String]) -> Option<String> {
    suggest_closest(needle, candidates.iter().map(String::as_str))
        .map(|s| format!("did you mean `{s}`?"))
}

fn suggest_map_hint(map_id: u16, data: &GameData) -> Option<String> {
    let needle = format!("0x{map_id:03X}");
    let candidates: Vec<String> = data
        .maps()
        .map(|(id, _)| format!("0x{:03X}", id.0))
        .collect();
    suggest_closest_id(&needle, &candidates)
}

fn suggest_tree_hint(tree_id: u8, pack: &psiv_data::DialogueSet) -> Option<String> {
    let needle = tree_id.to_string();
    let candidates: Vec<String> = pack
        .trees
        .trees
        .iter()
        .map(|t| t.tree.to_string())
        .collect();
    suggest_closest_id(&needle, &candidates)
}

fn suggest_sound_hint(id: u8, sound: &psiv_data::SoundFiles) -> Option<String> {
    let needle = format!("0x{id:02X}");
    let candidates: Vec<String> = sound
        .music_records()
        .chain(sound.sfx_records())
        .map(|r| format!("0x{:02X}", r.id))
        .collect();
    suggest_closest_id(&needle, &candidates)
}

fn suggest_music_hint(id: u8, sound: &psiv_data::SoundFiles) -> Option<String> {
    let needle = format!("0x{id:02X}");
    let candidates: Vec<String> = sound
        .music_records()
        .map(|r| format!("0x{:02X}", r.id))
        .collect();
    suggest_closest_id(&needle, &candidates)
}

fn suggest_panel_hint(id: u16, data: &GameData) -> Option<String> {
    let needle = id.to_string();
    let candidates: Vec<String> = data
        .scene_palettes()
        .panel_ids()
        .map(|pid| pid.to_string())
        .collect();
    suggest_closest_id(&needle, &candidates)
}

fn suggest_battle_hint(index: u16, battle: &BattleFiles) -> Option<String> {
    let needle = index.to_string();
    let candidates: Vec<String> = battle
        .formations
        .boss_formations
        .iter()
        .filter_map(|f| f.event_battle_index)
        .chain(battle.formations.formations.iter().filter_map(|f| f.id))
        .map(|id| id.to_string())
        .collect();
    suggest_closest_id(&needle, &candidates)
}

fn suggest_item_hint(item: u8, battle: &BattleFiles) -> Option<String> {
    let needle = item.to_string();
    let candidates: Vec<String> = battle
        .equipment
        .items
        .iter()
        .map(|i| i.id.to_string())
        .collect();
    suggest_closest_id(&needle, &candidates)
}
