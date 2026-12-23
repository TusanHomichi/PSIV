//! Statement compilation from parsed script tokens to [`DataSceneOp`].

use crate::data_scene::{
    DataCameraSubject, DataCell, DataDialogueWindow, DataMoneyTest, DataSceneOp,
};
use crate::diagnostics::{Diagnostic, SourceSpan, suggest_closest};

use super::PendingJump;
use super::parse::{
    ParseResult, SpannedToken, expect_argc, expect_argc_range, looks_numeric, parse_actor,
    parse_axis, parse_bool, parse_dialogue_source, parse_dialogue_tree_id, parse_dialogue_window,
    parse_dir, parse_flag, parse_formation_id, parse_i32, parse_i64, parse_item_id,
    parse_label_ref, parse_map_id, parse_mod_key, parse_mod_var_cmp, parse_sound_id, parse_u8,
    parse_u16, parse_u32, parse_usize, parse_wait_opt,
};
use super::symbols::SceneSymbolTable;

const KNOWN_STATEMENTS: &[&str] = &[
    "scene",
    "name",
    "target_map",
    "map",
    "end",
    "return",
    "wait",
    "wait_frames",
    "wait_actor",
    "goto",
    "jump",
    "skip",
    "set_flag",
    "clear_flag",
    "toggle_flag",
    "set_mod_flag",
    "clear_mod_flag",
    "set_mod_var",
    "add_mod_var",
    "branch_mod_flag",
    "branch_mod_var",
    "dialogue",
    "dialogue_resume",
    "set_dialogue_tree",
    "branch_choice",
    "branch_dialogue_end",
    "branch_money_below",
    "branch_inventory_full",
    "branch_vehicle",
    "fade_in",
    "fade_out",
    "init_vram",
    "play_sound",
    "sound",
    "sfx",
    "set_saved_music",
    "music",
    "face",
    "face_opposite",
    "face_party",
    "move_actor",
    "move_actor_to",
    "move_actor_to_actor",
    "move_actor_axis",
    "move_actor_offset",
    "move_actor_cmd",
    "place_actor",
    "set_actor_dest",
    "pan_camera",
    "load_map",
    "join_party",
    "remove_party",
    "set_party",
    "copy_char_slot",
    "swap_char_slots",
    "promote_npc",
    "despawn_npc",
    "set_npc_dialogue",
    "set_art_tile",
    "add_money",
    "give_meseta",
    "subtract_money",
    "take_meseta",
    "add_item",
    "give_item",
    "remove_item",
    "take_item",
    "restore_party_hp",
    "heal_party",
    "recover_stats",
    "start_battle",
    "battle",
    "set_follow_mode",
    "set_step_offset",
    "set_world",
    "overlap_characters",
    "set_cutscene_sprites",
    "panel_create",
    "panel_destroy_last",
    "panel_destroy_all",
    "dma_planes",
];

const PAN_CAMERA_MODES: &[&str] = &["at", "actor", "actor_x", "actor_shifted"];

#[expect(
    clippy::too_many_arguments,
    reason = "compiles one statement with file/line span context, symbol table, and output buffers"
)]
pub(super) fn compile_op(
    head: &SpannedToken,
    args: &[SpannedToken],
    file: &str,
    line_no: usize,
    stmt_span: SourceSpan,
    symbols: Option<&SceneSymbolTable>,
    ops: &mut Vec<DataSceneOp>,
    op_spans: &mut Vec<Option<SourceSpan>>,
    pending: &mut Vec<PendingJump>,
) -> ParseResult<()> {
    let op_idx = ops.len();
    let op = match head.text.as_str() {
        "end" => {
            expect_argc(head, args, 0, file, line_no)?;
            DataSceneOp::End
        }
        "return" => {
            expect_argc(head, args, 1, file, line_no)?;
            DataSceneOp::Return {
                value: parse_u16(&args[0].text, args[0].span(file, line_no))?,
            }
        }
        "wait" => {
            expect_argc(head, args, 1, file, line_no)?;
            DataSceneOp::Wait {
                ticks: parse_u16(&args[0].text, args[0].span(file, line_no))?,
            }
        }
        "wait_frames" => {
            expect_argc(head, args, 1, file, line_no)?;
            DataSceneOp::WaitFrames {
                frames: parse_u16(&args[0].text, args[0].span(file, line_no))?,
            }
        }
        "wait_actor" => {
            expect_argc(head, args, 1, file, line_no)?;
            DataSceneOp::WaitForActor {
                actor: parse_actor(&args[0].text, args[0].span(file, line_no))?,
            }
        }
        "goto" | "jump" => {
            expect_argc(head, args, 1, file, line_no)?;
            let label_span = args[0].span(file, line_no);
            let label = parse_label_ref(&args[0].text, label_span.clone())?;
            pending.push(PendingJump::Jump {
                op_idx,
                label,
                span: label_span,
            });
            DataSceneOp::Jump { to: 0 }
        }
        "skip" => {
            expect_argc(head, args, 1, file, line_no)?;
            DataSceneOp::SkipOps {
                count: parse_u16(&args[0].text, args[0].span(file, line_no))?,
            }
        }
        "set_flag" => {
            expect_argc_range(head, args, 1, 2, file, line_no)?;
            let flag = parse_flag(&args[0].text, args[0].span(file, line_no))?;
            let value = if args.len() == 2 {
                parse_bool(&args[1].text, args[1].span(file, line_no))?
            } else {
                true
            };
            DataSceneOp::SetFlag { flag, value }
        }
        "clear_flag" => {
            expect_argc(head, args, 1, file, line_no)?;
            let flag = parse_flag(&args[0].text, args[0].span(file, line_no))?;
            DataSceneOp::SetFlag { flag, value: false }
        }
        "toggle_flag" => {
            expect_argc(head, args, 1, file, line_no)?;
            DataSceneOp::ToggleFlag {
                flag: parse_flag(&args[0].text, args[0].span(file, line_no))?,
            }
        }
        "set_mod_flag" => {
            expect_argc_range(head, args, 1, 2, file, line_no)?;
            let key = parse_mod_key(&args[0].text, args[0].span(file, line_no))?;
            let value = if args.len() == 2 {
                parse_bool(&args[1].text, args[1].span(file, line_no))?
            } else {
                true
            };
            DataSceneOp::SetModFlag { key, value }
        }
        "clear_mod_flag" => {
            expect_argc(head, args, 1, file, line_no)?;
            let key = parse_mod_key(&args[0].text, args[0].span(file, line_no))?;
            DataSceneOp::SetModFlag { key, value: false }
        }
        "set_mod_var" => {
            expect_argc(head, args, 2, file, line_no)?;
            let key = parse_mod_key(&args[0].text, args[0].span(file, line_no))?;
            let value = parse_i64(&args[1].text, args[1].span(file, line_no))?;
            DataSceneOp::SetModVar { key, value }
        }
        "add_mod_var" => {
            expect_argc(head, args, 2, file, line_no)?;
            let key = parse_mod_key(&args[0].text, args[0].span(file, line_no))?;
            let delta = parse_i64(&args[1].text, args[1].span(file, line_no))?;
            DataSceneOp::AddModVar { key, delta }
        }
        "branch_mod_flag" => {
            expect_argc(head, args, 3, file, line_no)?;
            let key = parse_mod_key(&args[0].text, args[0].span(file, line_no))?;
            let set_span = args[1].span(file, line_no);
            let clear_span = args[2].span(file, line_no);
            let if_set = parse_label_ref(&args[1].text, set_span.clone())?;
            let if_clear = parse_label_ref(&args[2].text, clear_span.clone())?;
            pending.push(PendingJump::BranchModFlag {
                op_idx,
                if_set,
                set_span,
                if_clear,
                clear_span,
            });
            DataSceneOp::BranchModFlag {
                key,
                if_set: 0,
                if_clear: 0,
            }
        }
        "branch_mod_var" => {
            expect_argc(head, args, 5, file, line_no)?;
            let key = parse_mod_key(&args[0].text, args[0].span(file, line_no))?;
            let cmp = parse_mod_var_cmp(&args[1].text, args[1].span(file, line_no))?;
            let value = parse_i64(&args[2].text, args[2].span(file, line_no))?;
            let true_span = args[3].span(file, line_no);
            let false_span = args[4].span(file, line_no);
            let if_true = parse_label_ref(&args[3].text, true_span.clone())?;
            let if_false = parse_label_ref(&args[4].text, false_span.clone())?;
            pending.push(PendingJump::BranchModVar {
                op_idx,
                if_true,
                true_span,
                if_false,
                false_span,
            });
            DataSceneOp::BranchModVar {
                key,
                cmp,
                value,
                if_true: 0,
                if_false: 0,
            }
        }
        "dialogue" => {
            expect_argc_range(head, args, 1, 2, file, line_no)?;
            let source = parse_dialogue_source(&args[0].text, args[0].span(file, line_no))?;
            let window = if args.len() == 2 {
                parse_dialogue_window(&args[1].text, args[1].span(file, line_no))?
            } else {
                DataDialogueWindow::Standard
            };
            DataSceneOp::RunDialogue { source, window }
        }
        "dialogue_resume" => {
            expect_argc_range(head, args, 0, 1, file, line_no)?;
            if args.is_empty() {
                DataSceneOp::RunDialogueResume
            } else {
                DataSceneOp::RunDialogueResumeWithWindow {
                    window: parse_dialogue_window(&args[0].text, args[0].span(file, line_no))?,
                }
            }
        }
        "set_dialogue_tree" => {
            expect_argc(head, args, 1, file, line_no)?;
            let arg_span = args[0].span(file, line_no);
            if let Some(tree_arg) = args[0].text.strip_prefix("tree:") {
                let tree = parse_dialogue_tree_id(tree_arg, arg_span, symbols)?;
                DataSceneOp::SetDialogueTreeById { tree }
            } else if !looks_numeric(&args[0].text) && symbols.is_some() {
                let tree = parse_dialogue_tree_id(&args[0].text, arg_span, symbols)?;
                DataSceneOp::SetDialogueTreeById { tree }
            } else {
                DataSceneOp::SetDialogueTree {
                    rom_addr: parse_u32(&args[0].text, arg_span)?,
                }
            }
        }
        "branch_choice" => {
            expect_argc(head, args, 2, file, line_no)?;
            let yes_span = args[0].span(file, line_no);
            let no_span = args[1].span(file, line_no);
            let yes = parse_label_ref(&args[0].text, yes_span.clone())?;
            let no = parse_label_ref(&args[1].text, no_span.clone())?;
            pending.push(PendingJump::BranchChoice {
                op_idx,
                yes,
                yes_span,
                no,
                no_span,
            });
            DataSceneOp::BranchChoice {
                if_yes: 0,
                if_no: 0,
            }
        }
        "branch_dialogue_end" => {
            expect_argc(head, args, 1, file, line_no)?;
            let label_span = args[0].span(file, line_no);
            let label = parse_label_ref(&args[0].text, label_span.clone())?;
            pending.push(PendingJump::BranchDialogueEnd {
                op_idx,
                label,
                span: label_span,
            });
            DataSceneOp::BranchDialogueEnd { if_ended: 0 }
        }
        "branch_money_below" => {
            expect_argc(head, args, 3, file, line_no)?;
            let amount = parse_u32(&args[0].text, args[0].span(file, line_no))?;
            let below_span = args[1].span(file, line_no);
            let not_span = args[2].span(file, line_no);
            let below = parse_label_ref(&args[1].text, below_span.clone())?;
            let not = parse_label_ref(&args[2].text, not_span.clone())?;
            pending.push(PendingJump::BranchMoneyBelow {
                op_idx,
                below,
                below_span,
                not,
                not_span,
            });
            DataSceneOp::BranchIfMoneyBelow {
                amount,
                test: DataMoneyTest::Unsigned,
                if_below: 0,
                if_not: 0,
            }
        }
        "branch_inventory_full" => {
            expect_argc(head, args, 2, file, line_no)?;
            let full_span = args[0].span(file, line_no);
            let not_span = args[1].span(file, line_no);
            let full = parse_label_ref(&args[0].text, full_span.clone())?;
            let not = parse_label_ref(&args[1].text, not_span.clone())?;
            pending.push(PendingJump::BranchInventoryFull {
                op_idx,
                full,
                full_span,
                not,
                not_span,
            });
            DataSceneOp::BranchIfInventoryFull {
                if_full: 0,
                if_not: 0,
            }
        }
        "branch_vehicle" => {
            expect_argc(head, args, 2, file, line_no)?;
            let mounted_span = args[0].span(file, line_no);
            let on_foot_span = args[1].span(file, line_no);
            let mounted = parse_label_ref(&args[0].text, mounted_span.clone())?;
            let on_foot = parse_label_ref(&args[1].text, on_foot_span.clone())?;
            pending.push(PendingJump::BranchVehicle {
                op_idx,
                mounted,
                mounted_span,
                on_foot,
                on_foot_span,
            });
            DataSceneOp::BranchIfVehicle {
                if_mounted: 0,
                if_on_foot: 0,
            }
        }
        "fade_in" => {
            expect_argc(head, args, 0, file, line_no)?;
            DataSceneOp::FadeIn
        }
        "fade_out" => {
            expect_argc(head, args, 0, file, line_no)?;
            DataSceneOp::FadeOut
        }
        "init_vram" => {
            expect_argc(head, args, 0, file, line_no)?;
            DataSceneOp::InitVramAndCram
        }
        "play_sound" | "sound" | "sfx" => {
            expect_argc(head, args, 1, file, line_no)?;
            DataSceneOp::PlaySound {
                id: parse_sound_id(&args[0], file, line_no, symbols)?,
            }
        }
        "set_saved_music" | "music" => {
            expect_argc(head, args, 1, file, line_no)?;
            DataSceneOp::SetSavedMusic {
                id: parse_sound_id(&args[0], file, line_no, symbols)?,
            }
        }
        "face" => {
            expect_argc(head, args, 2, file, line_no)?;
            DataSceneOp::Face {
                actor: parse_actor(&args[0].text, args[0].span(file, line_no))?,
                facing: parse_dir(&args[1].text, args[1].span(file, line_no))?,
            }
        }
        "face_opposite" => {
            expect_argc(head, args, 2, file, line_no)?;
            DataSceneOp::FaceOppositeOf {
                actor: parse_actor(&args[0].text, args[0].span(file, line_no))?,
                of: parse_actor(&args[1].text, args[1].span(file, line_no))?,
            }
        }
        "face_party" => {
            expect_argc(head, args, 1, file, line_no)?;
            DataSceneOp::FaceParty {
                facing: parse_dir(&args[0].text, args[0].span(file, line_no))?,
            }
        }
        "move_actor" => {
            expect_argc(head, args, 3, file, line_no)?;
            DataSceneOp::MoveActor {
                actor: parse_actor(&args[0].text, args[0].span(file, line_no))?,
                to: DataCell {
                    x: parse_u16(&args[1].text, args[1].span(file, line_no))?,
                    y: parse_u16(&args[2].text, args[2].span(file, line_no))?,
                },
            }
        }
        "move_actor_to" => {
            expect_argc_range(head, args, 3, 4, file, line_no)?;
            DataSceneOp::MoveActorTo {
                actor: parse_actor(&args[0].text, args[0].span(file, line_no))?,
                x: parse_i32(&args[1].text, args[1].span(file, line_no))?,
                y: parse_i32(&args[2].text, args[2].span(file, line_no))?,
                wait: parse_wait_opt(args.get(3), file, line_no)?,
            }
        }
        "move_actor_to_actor" => {
            expect_argc_range(head, args, 2, 3, file, line_no)?;
            DataSceneOp::MoveActorToActor {
                actor: parse_actor(&args[0].text, args[0].span(file, line_no))?,
                target: parse_actor(&args[1].text, args[1].span(file, line_no))?,
                wait: parse_wait_opt(args.get(2), file, line_no)?,
            }
        }
        "move_actor_axis" => {
            expect_argc_range(head, args, 3, 4, file, line_no)?;
            DataSceneOp::MoveActorToActorAxis {
                actor: parse_actor(&args[0].text, args[0].span(file, line_no))?,
                target: parse_actor(&args[1].text, args[1].span(file, line_no))?,
                axis: parse_axis(&args[2].text, args[2].span(file, line_no))?,
                wait: parse_wait_opt(args.get(3), file, line_no)?,
            }
        }
        "move_actor_offset" => {
            expect_argc_range(head, args, 3, 4, file, line_no)?;
            DataSceneOp::MoveActorOffset {
                actor: parse_actor(&args[0].text, args[0].span(file, line_no))?,
                dx: parse_i32(&args[1].text, args[1].span(file, line_no))?,
                dy: parse_i32(&args[2].text, args[2].span(file, line_no))?,
                wait: parse_wait_opt(args.get(3), file, line_no)?,
            }
        }
        "move_actor_cmd" => {
            expect_argc_range(head, args, 2, 3, file, line_no)?;
            DataSceneOp::MoveActorCommand {
                actor: parse_actor(&args[0].text, args[0].span(file, line_no))?,
                command: parse_u8(&args[1].text, args[1].span(file, line_no))?,
                wait: parse_wait_opt(args.get(2), file, line_no)?,
            }
        }
        "place_actor" => {
            expect_argc(head, args, 3, file, line_no)?;
            DataSceneOp::PlaceActor {
                actor: parse_actor(&args[0].text, args[0].span(file, line_no))?,
                x: parse_i32(&args[1].text, args[1].span(file, line_no))?,
                y: parse_i32(&args[2].text, args[2].span(file, line_no))?,
            }
        }
        "set_actor_dest" => {
            expect_argc(head, args, 3, file, line_no)?;
            DataSceneOp::SetActorDest {
                actor: parse_actor(&args[0].text, args[0].span(file, line_no))?,
                x: parse_i32(&args[1].text, args[1].span(file, line_no))?,
                y: parse_i32(&args[2].text, args[2].span(file, line_no))?,
            }
        }
        "pan_camera" => compile_pan_camera(head, args, file, line_no)?,
        "load_map" => {
            expect_argc_range(head, args, 5, 7, file, line_no)?;
            DataSceneOp::LoadMap {
                map: parse_map_id(&args[0], file, line_no, symbols)?,
                prev_map: parse_map_id(&args[1], file, line_no, symbols)?,
                start_x: parse_u16(&args[2].text, args[2].span(file, line_no))?,
                start_y: parse_u16(&args[3].text, args[3].span(file, line_no))?,
                facing: parse_dir(&args[4].text, args[4].span(file, line_no))?,
                align: args
                    .get(5)
                    .map(|t| parse_u8(&t.text, t.span(file, line_no)))
                    .transpose()?
                    .unwrap_or(0),
                clear_load_flags: args
                    .get(6)
                    .map(|t| parse_u8(&t.text, t.span(file, line_no)))
                    .transpose()?
                    .unwrap_or(0),
            }
        }
        "join_party" => {
            expect_argc(head, args, 2, file, line_no)?;
            DataSceneOp::JoinParty {
                slot: parse_usize(&args[0].text, args[0].span(file, line_no))?,
                who: parse_u8(&args[1].text, args[1].span(file, line_no))?,
            }
        }
        "remove_party" => {
            expect_argc(head, args, 1, file, line_no)?;
            DataSceneOp::RemovePartyMember {
                who: parse_u8(&args[0].text, args[0].span(file, line_no))?,
            }
        }
        "set_party" => {
            expect_argc(head, args, 5, file, line_no)?;
            let mut slots = [None; 5];
            for (idx, tok) in args.iter().enumerate() {
                slots[idx] = if tok.text == "none" || tok.text == "-" {
                    None
                } else {
                    Some(parse_u8(&tok.text, tok.span(file, line_no))?)
                };
            }
            DataSceneOp::SetParty { slots }
        }
        "copy_char_slot" => {
            expect_argc(head, args, 2, file, line_no)?;
            DataSceneOp::CopyCharSlot {
                from: parse_usize(&args[0].text, args[0].span(file, line_no))?,
                to: parse_usize(&args[1].text, args[1].span(file, line_no))?,
            }
        }
        "swap_char_slots" => {
            expect_argc(head, args, 2, file, line_no)?;
            DataSceneOp::SwapCharSlots {
                a: parse_usize(&args[0].text, args[0].span(file, line_no))?,
                b: parse_usize(&args[1].text, args[1].span(file, line_no))?,
            }
        }
        "promote_npc" => {
            expect_argc(head, args, 5, file, line_no)?;
            DataSceneOp::PromoteNpcToChar {
                npc: parse_usize(&args[0].text, args[0].span(file, line_no))?,
                char_id: parse_u8(&args[1].text, args[1].span(file, line_no))?,
                slot: parse_usize(&args[2].text, args[2].span(file, line_no))?,
                art_tile: parse_u16(&args[3].text, args[3].span(file, line_no))?,
                facing: parse_dir(&args[4].text, args[4].span(file, line_no))?,
            }
        }
        "despawn_npc" => {
            expect_argc_range(head, args, 1, 2, file, line_no)?;
            DataSceneOp::DespawnNpc {
                npc_index: parse_usize(&args[0].text, args[0].span(file, line_no))?,
                count: args
                    .get(1)
                    .map(|t| parse_usize(&t.text, t.span(file, line_no)))
                    .transpose()?
                    .unwrap_or(1),
            }
        }
        "set_npc_dialogue" => {
            expect_argc(head, args, 2, file, line_no)?;
            DataSceneOp::SetNpcDialogue {
                npc_index: parse_usize(&args[0].text, args[0].span(file, line_no))?,
                dialogue_id: parse_u16(&args[1].text, args[1].span(file, line_no))?,
            }
        }
        "set_art_tile" => {
            expect_argc(head, args, 2, file, line_no)?;
            DataSceneOp::SetArtTile {
                actor: parse_actor(&args[0].text, args[0].span(file, line_no))?,
                tile: parse_u16(&args[1].text, args[1].span(file, line_no))?,
            }
        }
        "add_money" | "give_meseta" => {
            expect_argc(head, args, 1, file, line_no)?;
            DataSceneOp::AddMoney {
                amount: parse_u32(&args[0].text, args[0].span(file, line_no))?,
            }
        }
        "subtract_money" | "take_meseta" => {
            expect_argc(head, args, 1, file, line_no)?;
            DataSceneOp::SubtractMoney {
                amount: parse_u32(&args[0].text, args[0].span(file, line_no))?,
            }
        }
        "add_item" | "give_item" => {
            expect_argc(head, args, 1, file, line_no)?;
            DataSceneOp::AddItem {
                item: parse_item_id(&args[0], file, line_no, symbols)?,
            }
        }
        "remove_item" | "take_item" => {
            expect_argc(head, args, 1, file, line_no)?;
            DataSceneOp::RemoveItem {
                item: parse_item_id(&args[0], file, line_no, symbols)?,
            }
        }
        "restore_party_hp" | "heal_party" => {
            expect_argc(head, args, 1, file, line_no)?;
            DataSceneOp::RestorePartyHp {
                amount: parse_u16(&args[0].text, args[0].span(file, line_no))?,
            }
        }
        "recover_stats" => {
            expect_argc(head, args, 0, file, line_no)?;
            DataSceneOp::RecoverStats
        }
        "start_battle" | "battle" => {
            expect_argc(head, args, 1, file, line_no)?;
            DataSceneOp::StartBattle {
                index: parse_formation_id(&args[0], file, line_no, symbols)?,
            }
        }
        "set_follow_mode" => {
            expect_argc(head, args, 1, file, line_no)?;
            DataSceneOp::SetFollowMode {
                bits: parse_u8(&args[0].text, args[0].span(file, line_no))?,
            }
        }
        "set_step_offset" => {
            expect_argc(head, args, 1, file, line_no)?;
            DataSceneOp::SetStepOffset {
                value: parse_u8(&args[0].text, args[0].span(file, line_no))?,
            }
        }
        "set_world" => {
            expect_argc(head, args, 1, file, line_no)?;
            DataSceneOp::SetWorldIndex {
                world: parse_u8(&args[0].text, args[0].span(file, line_no))?,
            }
        }
        "overlap_characters" => {
            expect_argc(head, args, 0, file, line_no)?;
            DataSceneOp::OverlapCharacters
        }
        "set_cutscene_sprites" => {
            expect_argc(head, args, 1, file, line_no)?;
            DataSceneOp::SetRenderSpritesInCutscene {
                enabled: parse_bool(&args[0].text, args[0].span(file, line_no))?,
            }
        }
        "panel_create" => {
            expect_argc(head, args, 1, file, line_no)?;
            DataSceneOp::PanelCreate {
                id: parse_u16(&args[0].text, args[0].span(file, line_no))?,
            }
        }
        "panel_destroy_last" => {
            expect_argc(head, args, 0, file, line_no)?;
            DataSceneOp::PanelDestroyLast
        }
        "panel_destroy_all" => {
            expect_argc(head, args, 0, file, line_no)?;
            DataSceneOp::PanelDestroyAll
        }
        "dma_planes" => {
            expect_argc(head, args, 0, file, line_no)?;
            DataSceneOp::DmaPlanes
        }
        other => {
            return Err(Box::new(
                Diagnostic::error("scene.unknown_op", format!("unknown statement `{other}`"))
                    .with_span(head.span(file, line_no))
                    .with_optional_hint(
                        suggest_closest(other, KNOWN_STATEMENTS.iter().copied())
                            .map(|s| format!("did you mean `{s}`?")),
                    ),
            ));
        }
    };
    ops.push(op);
    op_spans.push(Some(stmt_span));
    Ok(())
}

fn compile_pan_camera(
    head: &SpannedToken,
    args: &[SpannedToken],
    file: &str,
    line_no: usize,
) -> ParseResult<DataSceneOp> {
    expect_argc_range(head, args, 3, 4, file, line_no)?;
    let (subject, speed) = match args[0].text.as_str() {
        "at" => {
            if args.len() != 4 {
                return Err(Box::new(
                    Diagnostic::error(
                        "scene.wrong_arity",
                        "`pan_camera at <x> <y> <speed>` expects 4 arguments",
                    )
                    .with_span(head.span(file, line_no)),
                ));
            }
            (
                DataCameraSubject::At {
                    x: parse_i32(&args[1].text, args[1].span(file, line_no))?,
                    y: parse_i32(&args[2].text, args[2].span(file, line_no))?,
                },
                parse_u16(&args[3].text, args[3].span(file, line_no))?,
            )
        }
        "actor" => {
            if args.len() != 3 {
                return Err(Box::new(
                    Diagnostic::error(
                        "scene.wrong_arity",
                        "`pan_camera actor <actor> <speed>` expects 3 arguments",
                    )
                    .with_span(head.span(file, line_no)),
                ));
            }
            (
                DataCameraSubject::Actor {
                    actor: parse_actor(&args[1].text, args[1].span(file, line_no))?,
                },
                parse_u16(&args[2].text, args[2].span(file, line_no))?,
            )
        }
        "actor_x" => {
            if args.len() != 4 {
                return Err(Box::new(
                    Diagnostic::error(
                        "scene.wrong_arity",
                        "`pan_camera actor_x <actor> <y> <speed>` expects 4 arguments",
                    )
                    .with_span(head.span(file, line_no)),
                ));
            }
            (
                DataCameraSubject::ActorX {
                    actor: parse_actor(&args[1].text, args[1].span(file, line_no))?,
                    y: parse_i32(&args[2].text, args[2].span(file, line_no))?,
                },
                parse_u16(&args[3].text, args[3].span(file, line_no))?,
            )
        }
        "actor_shifted" => {
            if args.len() != 4 {
                return Err(Box::new(
                    Diagnostic::error(
                        "scene.wrong_arity",
                        "`pan_camera actor_shifted <actor> <dx> <speed>` expects 4 arguments",
                    )
                    .with_span(head.span(file, line_no)),
                ));
            }
            (
                DataCameraSubject::ActorShifted {
                    actor: parse_actor(&args[1].text, args[1].span(file, line_no))?,
                    dx: parse_i32(&args[2].text, args[2].span(file, line_no))?,
                },
                parse_u16(&args[3].text, args[3].span(file, line_no))?,
            )
        }
        other => {
            return Err(Box::new(
                Diagnostic::error(
                    "scene.invalid_camera_mode",
                    format!("unknown `pan_camera` mode `{other}`"),
                )
                .with_span(args[0].span(file, line_no))
                .with_optional_hint(
                    suggest_closest(other, PAN_CAMERA_MODES.iter().copied())
                        .map(|s| format!("did you mean `{s}`?")),
                ),
            ));
        }
    };
    Ok(DataSceneOp::PanCamera { subject, speed })
}
