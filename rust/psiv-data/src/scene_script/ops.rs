//! Statement compilation from parsed script tokens to [`DataSceneOp`].

use crate::data_scene::{
    DataCameraSubject, DataCell, DataDialogueWindow, DataMoneyTest, DataSceneOp,
};

use super::parse::{
    expect_argc, expect_argc_range, parse_actor, parse_axis, parse_bool, parse_dialogue_source,
    parse_dialogue_window, parse_dir, parse_flag, parse_i32, parse_label_ref, parse_u8, parse_u16,
    parse_u32, parse_usize, parse_wait_opt,
};
use super::{PendingJump, SceneScriptError};

#[allow(clippy::too_many_lines)]
pub(super) fn compile_op(
    head: &str,
    args: &[String],
    line_no: usize,
    ops: &mut Vec<DataSceneOp>,
    pending: &mut Vec<PendingJump>,
) -> Result<(), SceneScriptError> {
    match head {
        "end" => {
            expect_argc(head, args, 0, line_no)?;
            ops.push(DataSceneOp::End);
        }
        "return" => {
            expect_argc(head, args, 1, line_no)?;
            ops.push(DataSceneOp::Return {
                value: parse_u16(&args[0], line_no)?,
            });
        }
        "wait" => {
            expect_argc(head, args, 1, line_no)?;
            ops.push(DataSceneOp::Wait {
                ticks: parse_u16(&args[0], line_no)?,
            });
        }
        "wait_frames" => {
            expect_argc(head, args, 1, line_no)?;
            ops.push(DataSceneOp::WaitFrames {
                frames: parse_u16(&args[0], line_no)?,
            });
        }
        "wait_actor" => {
            expect_argc(head, args, 1, line_no)?;
            ops.push(DataSceneOp::WaitForActor {
                actor: parse_actor(&args[0], line_no)?,
            });
        }
        "goto" | "jump" => {
            expect_argc(head, args, 1, line_no)?;
            let label = parse_label_ref(&args[0], line_no)?;
            let op_idx = ops.len();
            ops.push(DataSceneOp::Jump { to: 0 });
            pending.push(PendingJump::Jump {
                op_idx,
                label,
                line: line_no,
            });
        }
        "skip" => {
            expect_argc(head, args, 1, line_no)?;
            ops.push(DataSceneOp::SkipOps {
                count: parse_u16(&args[0], line_no)?,
            });
        }
        "set_flag" => {
            expect_argc_range(head, args, 1, 2, line_no)?;
            let flag = parse_flag(&args[0], line_no)?;
            let value = if args.len() == 2 {
                parse_bool(&args[1], line_no)?
            } else {
                true
            };
            ops.push(DataSceneOp::SetFlag { flag, value });
        }
        "clear_flag" => {
            expect_argc(head, args, 1, line_no)?;
            let flag = parse_flag(&args[0], line_no)?;
            ops.push(DataSceneOp::SetFlag { flag, value: false });
        }
        "toggle_flag" => {
            expect_argc(head, args, 1, line_no)?;
            ops.push(DataSceneOp::ToggleFlag {
                flag: parse_flag(&args[0], line_no)?,
            });
        }
        "dialogue" => {
            expect_argc_range(head, args, 1, 2, line_no)?;
            let source = parse_dialogue_source(&args[0], line_no)?;
            let window = if args.len() == 2 {
                parse_dialogue_window(&args[1], line_no)?
            } else {
                DataDialogueWindow::Standard
            };
            ops.push(DataSceneOp::RunDialogue { source, window });
        }
        "dialogue_resume" => {
            expect_argc_range(head, args, 0, 1, line_no)?;
            if args.is_empty() {
                ops.push(DataSceneOp::RunDialogueResume);
            } else {
                ops.push(DataSceneOp::RunDialogueResumeWithWindow {
                    window: parse_dialogue_window(&args[0], line_no)?,
                });
            }
        }
        "set_dialogue_tree" => {
            expect_argc(head, args, 1, line_no)?;
            ops.push(DataSceneOp::SetDialogueTree {
                rom_addr: parse_u32(&args[0], line_no)?,
            });
        }
        "branch_choice" => {
            expect_argc(head, args, 2, line_no)?;
            let yes = parse_label_ref(&args[0], line_no)?;
            let no = parse_label_ref(&args[1], line_no)?;
            let op_idx = ops.len();
            ops.push(DataSceneOp::BranchChoice {
                if_yes: 0,
                if_no: 0,
            });
            pending.push(PendingJump::BranchChoice {
                op_idx,
                yes,
                no,
                line: line_no,
            });
        }
        "branch_dialogue_end" => {
            expect_argc(head, args, 1, line_no)?;
            let label = parse_label_ref(&args[0], line_no)?;
            let op_idx = ops.len();
            ops.push(DataSceneOp::BranchDialogueEnd { if_ended: 0 });
            pending.push(PendingJump::BranchDialogueEnd {
                op_idx,
                label,
                line: line_no,
            });
        }
        "branch_money_below" => {
            expect_argc(head, args, 3, line_no)?;
            let amount = parse_u32(&args[0], line_no)?;
            let below = parse_label_ref(&args[1], line_no)?;
            let not = parse_label_ref(&args[2], line_no)?;
            let op_idx = ops.len();
            ops.push(DataSceneOp::BranchIfMoneyBelow {
                amount,
                test: DataMoneyTest::Unsigned,
                if_below: 0,
                if_not: 0,
            });
            pending.push(PendingJump::BranchMoneyBelow {
                op_idx,
                below,
                not,
                line: line_no,
            });
        }
        "branch_inventory_full" => {
            expect_argc(head, args, 2, line_no)?;
            let full = parse_label_ref(&args[0], line_no)?;
            let not = parse_label_ref(&args[1], line_no)?;
            let op_idx = ops.len();
            ops.push(DataSceneOp::BranchIfInventoryFull {
                if_full: 0,
                if_not: 0,
            });
            pending.push(PendingJump::BranchInventoryFull {
                op_idx,
                full,
                not,
                line: line_no,
            });
        }
        "branch_vehicle" => {
            expect_argc(head, args, 2, line_no)?;
            let mounted = parse_label_ref(&args[0], line_no)?;
            let on_foot = parse_label_ref(&args[1], line_no)?;
            let op_idx = ops.len();
            ops.push(DataSceneOp::BranchIfVehicle {
                if_mounted: 0,
                if_on_foot: 0,
            });
            pending.push(PendingJump::BranchVehicle {
                op_idx,
                mounted,
                on_foot,
                line: line_no,
            });
        }
        "fade_in" => {
            expect_argc(head, args, 0, line_no)?;
            ops.push(DataSceneOp::FadeIn);
        }
        "fade_out" => {
            expect_argc(head, args, 0, line_no)?;
            ops.push(DataSceneOp::FadeOut);
        }
        "init_vram" => {
            expect_argc(head, args, 0, line_no)?;
            ops.push(DataSceneOp::InitVramAndCram);
        }
        "play_sound" | "sound" | "sfx" => {
            expect_argc(head, args, 1, line_no)?;
            ops.push(DataSceneOp::PlaySound {
                id: parse_u8(&args[0], line_no)?,
            });
        }
        "set_saved_music" | "music" => {
            expect_argc(head, args, 1, line_no)?;
            ops.push(DataSceneOp::SetSavedMusic {
                id: parse_u8(&args[0], line_no)?,
            });
        }
        "face" => {
            expect_argc(head, args, 2, line_no)?;
            ops.push(DataSceneOp::Face {
                actor: parse_actor(&args[0], line_no)?,
                facing: parse_dir(&args[1], line_no)?,
            });
        }
        "face_opposite" => {
            expect_argc(head, args, 2, line_no)?;
            ops.push(DataSceneOp::FaceOppositeOf {
                actor: parse_actor(&args[0], line_no)?,
                of: parse_actor(&args[1], line_no)?,
            });
        }
        "face_party" => {
            expect_argc(head, args, 1, line_no)?;
            ops.push(DataSceneOp::FaceParty {
                facing: parse_dir(&args[0], line_no)?,
            });
        }
        "move_actor" => {
            expect_argc(head, args, 3, line_no)?;
            ops.push(DataSceneOp::MoveActor {
                actor: parse_actor(&args[0], line_no)?,
                to: DataCell {
                    x: parse_u16(&args[1], line_no)?,
                    y: parse_u16(&args[2], line_no)?,
                },
            });
        }
        "move_actor_to" => {
            expect_argc_range(head, args, 3, 4, line_no)?;
            ops.push(DataSceneOp::MoveActorTo {
                actor: parse_actor(&args[0], line_no)?,
                x: parse_i32(&args[1], line_no)?,
                y: parse_i32(&args[2], line_no)?,
                wait: parse_wait_opt(args.get(3).map(String::as_str), line_no)?,
            });
        }
        "move_actor_to_actor" => {
            expect_argc_range(head, args, 2, 3, line_no)?;
            ops.push(DataSceneOp::MoveActorToActor {
                actor: parse_actor(&args[0], line_no)?,
                target: parse_actor(&args[1], line_no)?,
                wait: parse_wait_opt(args.get(2).map(String::as_str), line_no)?,
            });
        }
        "move_actor_axis" => {
            expect_argc_range(head, args, 3, 4, line_no)?;
            ops.push(DataSceneOp::MoveActorToActorAxis {
                actor: parse_actor(&args[0], line_no)?,
                target: parse_actor(&args[1], line_no)?,
                axis: parse_axis(&args[2], line_no)?,
                wait: parse_wait_opt(args.get(3).map(String::as_str), line_no)?,
            });
        }
        "move_actor_offset" => {
            expect_argc_range(head, args, 3, 4, line_no)?;
            ops.push(DataSceneOp::MoveActorOffset {
                actor: parse_actor(&args[0], line_no)?,
                dx: parse_i32(&args[1], line_no)?,
                dy: parse_i32(&args[2], line_no)?,
                wait: parse_wait_opt(args.get(3).map(String::as_str), line_no)?,
            });
        }
        "move_actor_cmd" => {
            expect_argc_range(head, args, 2, 3, line_no)?;
            ops.push(DataSceneOp::MoveActorCommand {
                actor: parse_actor(&args[0], line_no)?,
                command: parse_u8(&args[1], line_no)?,
                wait: parse_wait_opt(args.get(2).map(String::as_str), line_no)?,
            });
        }
        "place_actor" => {
            expect_argc(head, args, 3, line_no)?;
            ops.push(DataSceneOp::PlaceActor {
                actor: parse_actor(&args[0], line_no)?,
                x: parse_i32(&args[1], line_no)?,
                y: parse_i32(&args[2], line_no)?,
            });
        }
        "set_actor_dest" => {
            expect_argc(head, args, 3, line_no)?;
            ops.push(DataSceneOp::SetActorDest {
                actor: parse_actor(&args[0], line_no)?,
                x: parse_i32(&args[1], line_no)?,
                y: parse_i32(&args[2], line_no)?,
            });
        }
        "pan_camera" => compile_pan_camera(args, line_no, ops)?,
        "load_map" => {
            expect_argc_range(head, args, 5, 7, line_no)?;
            ops.push(DataSceneOp::LoadMap {
                map: parse_u16(&args[0], line_no)?,
                prev_map: parse_u16(&args[1], line_no)?,
                start_x: parse_u16(&args[2], line_no)?,
                start_y: parse_u16(&args[3], line_no)?,
                facing: parse_dir(&args[4], line_no)?,
                align: args
                    .get(5)
                    .map(|s| parse_u8(s, line_no))
                    .transpose()?
                    .unwrap_or(0),
                clear_load_flags: args
                    .get(6)
                    .map(|s| parse_u8(s, line_no))
                    .transpose()?
                    .unwrap_or(0),
            });
        }
        "join_party" => {
            expect_argc(head, args, 2, line_no)?;
            ops.push(DataSceneOp::JoinParty {
                slot: parse_usize(&args[0], line_no)?,
                who: parse_u8(&args[1], line_no)?,
            });
        }
        "remove_party" => {
            expect_argc(head, args, 1, line_no)?;
            ops.push(DataSceneOp::RemovePartyMember {
                who: parse_u8(&args[0], line_no)?,
            });
        }
        "set_party" => {
            expect_argc(head, args, 5, line_no)?;
            let mut slots = [None; 5];
            for (idx, tok) in args.iter().enumerate() {
                slots[idx] = if tok == "none" || tok == "-" {
                    None
                } else {
                    Some(parse_u8(tok, line_no)?)
                };
            }
            ops.push(DataSceneOp::SetParty { slots });
        }
        "copy_char_slot" => {
            expect_argc(head, args, 2, line_no)?;
            ops.push(DataSceneOp::CopyCharSlot {
                from: parse_usize(&args[0], line_no)?,
                to: parse_usize(&args[1], line_no)?,
            });
        }
        "swap_char_slots" => {
            expect_argc(head, args, 2, line_no)?;
            ops.push(DataSceneOp::SwapCharSlots {
                a: parse_usize(&args[0], line_no)?,
                b: parse_usize(&args[1], line_no)?,
            });
        }
        "promote_npc" => {
            expect_argc(head, args, 5, line_no)?;
            ops.push(DataSceneOp::PromoteNpcToChar {
                npc: parse_usize(&args[0], line_no)?,
                char_id: parse_u8(&args[1], line_no)?,
                slot: parse_usize(&args[2], line_no)?,
                art_tile: parse_u16(&args[3], line_no)?,
                facing: parse_dir(&args[4], line_no)?,
            });
        }
        "despawn_npc" => {
            expect_argc_range(head, args, 1, 2, line_no)?;
            ops.push(DataSceneOp::DespawnNpc {
                npc_index: parse_usize(&args[0], line_no)?,
                count: args
                    .get(1)
                    .map(|s| parse_usize(s, line_no))
                    .transpose()?
                    .unwrap_or(1),
            });
        }
        "set_npc_dialogue" => {
            expect_argc(head, args, 2, line_no)?;
            ops.push(DataSceneOp::SetNpcDialogue {
                npc_index: parse_usize(&args[0], line_no)?,
                dialogue_id: parse_u16(&args[1], line_no)?,
            });
        }
        "set_art_tile" => {
            expect_argc(head, args, 2, line_no)?;
            ops.push(DataSceneOp::SetArtTile {
                actor: parse_actor(&args[0], line_no)?,
                tile: parse_u16(&args[1], line_no)?,
            });
        }
        "add_money" | "give_meseta" => {
            expect_argc(head, args, 1, line_no)?;
            ops.push(DataSceneOp::AddMoney {
                amount: parse_u32(&args[0], line_no)?,
            });
        }
        "subtract_money" | "take_meseta" => {
            expect_argc(head, args, 1, line_no)?;
            ops.push(DataSceneOp::SubtractMoney {
                amount: parse_u32(&args[0], line_no)?,
            });
        }
        "add_item" | "give_item" => {
            expect_argc(head, args, 1, line_no)?;
            ops.push(DataSceneOp::AddItem {
                item: parse_u8(&args[0], line_no)?,
            });
        }
        "remove_item" | "take_item" => {
            expect_argc(head, args, 1, line_no)?;
            ops.push(DataSceneOp::RemoveItem {
                item: parse_u8(&args[0], line_no)?,
            });
        }
        "restore_party_hp" | "heal_party" => {
            expect_argc(head, args, 1, line_no)?;
            ops.push(DataSceneOp::RestorePartyHp {
                amount: parse_u16(&args[0], line_no)?,
            });
        }
        "recover_stats" => {
            expect_argc(head, args, 0, line_no)?;
            ops.push(DataSceneOp::RecoverStats);
        }
        "start_battle" | "battle" => {
            expect_argc(head, args, 1, line_no)?;
            ops.push(DataSceneOp::StartBattle {
                index: parse_u16(&args[0], line_no)?,
            });
        }
        "set_follow_mode" => {
            expect_argc(head, args, 1, line_no)?;
            ops.push(DataSceneOp::SetFollowMode {
                bits: parse_u8(&args[0], line_no)?,
            });
        }
        "set_step_offset" => {
            expect_argc(head, args, 1, line_no)?;
            ops.push(DataSceneOp::SetStepOffset {
                value: parse_u8(&args[0], line_no)?,
            });
        }
        "set_world" => {
            expect_argc(head, args, 1, line_no)?;
            ops.push(DataSceneOp::SetWorldIndex {
                world: parse_u8(&args[0], line_no)?,
            });
        }
        "overlap_characters" => {
            expect_argc(head, args, 0, line_no)?;
            ops.push(DataSceneOp::OverlapCharacters);
        }
        "set_cutscene_sprites" => {
            expect_argc(head, args, 1, line_no)?;
            ops.push(DataSceneOp::SetRenderSpritesInCutscene {
                enabled: parse_bool(&args[0], line_no)?,
            });
        }
        "panel_create" => {
            expect_argc(head, args, 1, line_no)?;
            ops.push(DataSceneOp::PanelCreate {
                id: parse_u16(&args[0], line_no)?,
            });
        }
        "panel_destroy_last" => {
            expect_argc(head, args, 0, line_no)?;
            ops.push(DataSceneOp::PanelDestroyLast);
        }
        "panel_destroy_all" => {
            expect_argc(head, args, 0, line_no)?;
            ops.push(DataSceneOp::PanelDestroyAll);
        }
        "dma_planes" => {
            expect_argc(head, args, 0, line_no)?;
            ops.push(DataSceneOp::DmaPlanes);
        }
        other => {
            return Err(SceneScriptError::new(
                line_no,
                format!("unknown statement `{other}`"),
            ));
        }
    }
    Ok(())
}

fn compile_pan_camera(
    args: &[String],
    line_no: usize,
    ops: &mut Vec<DataSceneOp>,
) -> Result<(), SceneScriptError> {
    expect_argc_range("pan_camera", args, 3, 4, line_no)?;
    let (subject, speed) = match args[0].as_str() {
        "at" => {
            if args.len() != 4 {
                return Err(SceneScriptError::new(
                    line_no,
                    "`pan_camera at <x> <y> <speed>` expects 4 arguments",
                ));
            }
            (
                DataCameraSubject::At {
                    x: parse_i32(&args[1], line_no)?,
                    y: parse_i32(&args[2], line_no)?,
                },
                parse_u16(&args[3], line_no)?,
            )
        }
        "actor" => {
            if args.len() != 3 {
                return Err(SceneScriptError::new(
                    line_no,
                    "`pan_camera actor <actor> <speed>` expects 3 arguments",
                ));
            }
            (
                DataCameraSubject::Actor {
                    actor: parse_actor(&args[1], line_no)?,
                },
                parse_u16(&args[2], line_no)?,
            )
        }
        "actor_x" => {
            if args.len() != 4 {
                return Err(SceneScriptError::new(
                    line_no,
                    "`pan_camera actor_x <actor> <y> <speed>` expects 4 arguments",
                ));
            }
            (
                DataCameraSubject::ActorX {
                    actor: parse_actor(&args[1], line_no)?,
                    y: parse_i32(&args[2], line_no)?,
                },
                parse_u16(&args[3], line_no)?,
            )
        }
        "actor_shifted" => {
            if args.len() != 4 {
                return Err(SceneScriptError::new(
                    line_no,
                    "`pan_camera actor_shifted <actor> <dx> <speed>` expects 4 arguments",
                ));
            }
            (
                DataCameraSubject::ActorShifted {
                    actor: parse_actor(&args[1], line_no)?,
                    dx: parse_i32(&args[2], line_no)?,
                },
                parse_u16(&args[3], line_no)?,
            )
        }
        other => {
            return Err(SceneScriptError::new(
                line_no,
                format!("unknown `pan_camera` mode `{other}`"),
            ));
        }
    };
    ops.push(DataSceneOp::PanCamera { subject, speed });
    Ok(())
}
