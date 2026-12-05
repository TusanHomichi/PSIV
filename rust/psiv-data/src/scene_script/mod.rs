//! Human-readable line-based scene script compiler (`scenes/*.script`) lowering
//! to [`crate::DataSceneProgram`].

use std::collections::BTreeMap;
use std::fmt;

use crate::data_scene::{DATA_SCENE_FORMAT_VERSION, DataSceneOp, DataSceneProgram};

mod ops;
mod parse;

use ops::compile_op;
use parse::{
    CondHeader, expect_argc, parse_cond_header, parse_label_ref, parse_u16, strip_comment,
    tokenize, validate_label_name,
};

/// Error produced when compiling a `.script` scene file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SceneScriptError {
    /// One-based source line where the error occurred.
    pub line: usize,
    /// Actionable failure reason.
    pub message: String,
}

impl SceneScriptError {
    pub(crate) fn new(line: usize, message: impl Into<String>) -> Self {
        Self {
            line,
            message: message.into(),
        }
    }
}

impl fmt::Display for SceneScriptError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for SceneScriptError {}

#[derive(Debug, Clone)]
pub(super) enum PendingJump {
    Jump {
        op_idx: usize,
        label: String,
        line: usize,
    },
    BranchFlagTrue {
        op_idx: usize,
        inverted: bool,
        label: String,
        line: usize,
    },
    BranchPartyTrue {
        op_idx: usize,
        inverted: bool,
        label: String,
        line: usize,
    },
    BranchChoice {
        op_idx: usize,
        yes: String,
        no: String,
        line: usize,
    },
    BranchDialogueEnd {
        op_idx: usize,
        label: String,
        line: usize,
    },
    BranchMoneyBelow {
        op_idx: usize,
        below: String,
        not: String,
        line: usize,
    },
    BranchInventoryFull {
        op_idx: usize,
        full: String,
        not: String,
        line: usize,
    },
    BranchVehicle {
        op_idx: usize,
        mounted: String,
        on_foot: String,
        line: usize,
    },
}

#[derive(Debug, Clone)]
enum BlockCondition {
    Flag { inverted: bool },
    Party { inverted: bool },
}

#[derive(Debug, Clone)]
struct IfBlock {
    cond_op: usize,
    cond_kind: BlockCondition,
    else_jump_op: Option<usize>,
    open_line: usize,
}

/// Compile a human-readable `.script` scene source into a [`DataSceneProgram`].
///
/// `#` comments and blank lines are ignored. Scripts require a `scene <u16>`
/// header directive, accept optional `name "..."` and `target_map <u16>` / `map <u16>`,
/// and support `@label:` declarations, `goto @label`, `if [not] flag(<bank>:<id>) goto @label`,
/// structured `if ... { ... } [else { ... }]` blocks, and typed scene statements.
pub fn parse_scene_script(source: &str) -> Result<DataSceneProgram, SceneScriptError> {
    let mut event_id: Option<u16> = None;
    let mut name: Option<String> = None;
    let mut target_map: Option<u16> = None;
    let mut ops: Vec<DataSceneOp> = Vec::new();
    let mut labels: BTreeMap<String, usize> = BTreeMap::new();
    let mut pending: Vec<PendingJump> = Vec::new();
    let mut blocks: Vec<IfBlock> = Vec::new();

    for (zero_idx, raw_line) in source.lines().enumerate() {
        let line_no = zero_idx + 1;
        let stripped = strip_comment(raw_line).trim();
        if stripped.is_empty() {
            continue;
        }

        if let Some(after_brace) = stripped.strip_prefix('}') {
            let rest = after_brace.trim();
            if rest.is_empty() {
                close_if_block(&mut blocks, &mut ops, line_no)?;
                continue;
            }
            if let Some(else_rest) = rest.strip_prefix("else")
                && else_rest.trim() == "{"
            {
                enter_else_block(&mut blocks, &mut ops, line_no)?;
                continue;
            }
            return Err(SceneScriptError::new(
                line_no,
                format!("unexpected trailing tokens after `}}`: `{rest}`"),
            ));
        }

        if let Some(else_rest) = stripped.strip_prefix("else")
            && else_rest.trim() == "{"
        {
            enter_else_block(&mut blocks, &mut ops, line_no)?;
            continue;
        }

        if let Some(rest) = stripped.strip_prefix('@') {
            if let Some(label_name) = rest.strip_suffix(':') {
                let label = label_name.trim();
                validate_label_name(label, line_no)?;
                if labels.insert(label.to_owned(), ops.len()).is_some() {
                    return Err(SceneScriptError::new(
                        line_no,
                        format!("duplicate label `@{label}`"),
                    ));
                }
                continue;
            }
            return Err(SceneScriptError::new(
                line_no,
                "label declaration must end with `:` (e.g. `@loop:`)",
            ));
        }

        if stripped.starts_with("if ") || stripped.starts_with("if\t") {
            compile_if_statement(stripped, line_no, &mut ops, &mut pending, &mut blocks)?;
            continue;
        }

        let tokens = tokenize(stripped, line_no)?;
        if tokens.is_empty() {
            continue;
        }
        let head = tokens[0].as_str();
        let args = &tokens[1..];
        match head {
            "scene" => {
                expect_argc(head, args, 1, line_no)?;
                let id = parse_u16(&args[0], line_no)?;
                if event_id.replace(id).is_some() {
                    return Err(SceneScriptError::new(
                        line_no,
                        "duplicate `scene` header directive",
                    ));
                }
            }
            "name" => {
                expect_argc(head, args, 1, line_no)?;
                if args[0].trim().is_empty() {
                    return Err(SceneScriptError::new(
                        line_no,
                        "scene `name` must not be empty",
                    ));
                }
                name = Some(args[0].clone());
            }
            "target_map" | "map" => {
                expect_argc(head, args, 1, line_no)?;
                target_map = Some(parse_u16(&args[0], line_no)?);
            }
            _ => compile_op(head, args, line_no, &mut ops, &mut pending)?,
        }
    }

    if let Some(open) = blocks.pop() {
        return Err(SceneScriptError::new(
            open.open_line,
            "unclosed `if { ... }` block (missing `}`)",
        ));
    }

    let event_id = event_id.ok_or_else(|| {
        SceneScriptError::new(1, "missing required `scene <id>` header directive")
    })?;

    if ops.is_empty()
        || !matches!(
            ops.last(),
            Some(DataSceneOp::End | DataSceneOp::Return { .. })
        )
    {
        ops.push(DataSceneOp::End);
    }

    resolve_pending_jumps(&mut ops, &labels, &pending)?;

    let scene_name = name.unwrap_or_else(|| format!("script_0x{event_id:04X}"));
    Ok(DataSceneProgram {
        format_version: DATA_SCENE_FORMAT_VERSION,
        name: scene_name,
        event_id,
        target_map,
        ops,
    })
}

fn compile_if_statement(
    line: &str,
    line_no: usize,
    ops: &mut Vec<DataSceneOp>,
    pending: &mut Vec<PendingJump>,
    blocks: &mut Vec<IfBlock>,
) -> Result<(), SceneScriptError> {
    if let Some(head) = line.strip_suffix('{') {
        let cond_text = head.trim().strip_prefix("if").unwrap_or("").trim();
        let cond = parse_cond_header(cond_text, line_no)?;
        let op_idx = ops.len();
        match cond {
            CondHeader::Flag { flag, inverted } => {
                ops.push(DataSceneOp::BranchFlag {
                    flag,
                    if_set: op_idx + 1,
                    if_clear: op_idx + 1,
                });
                blocks.push(IfBlock {
                    cond_op: op_idx,
                    cond_kind: BlockCondition::Flag { inverted },
                    else_jump_op: None,
                    open_line: line_no,
                });
            }
            CondHeader::Party { who, inverted } => {
                ops.push(DataSceneOp::BranchIfPartyMember {
                    who,
                    if_present: op_idx + 1,
                    if_absent: op_idx + 1,
                });
                blocks.push(IfBlock {
                    cond_op: op_idx,
                    cond_kind: BlockCondition::Party { inverted },
                    else_jump_op: None,
                    open_line: line_no,
                });
            }
        }
        return Ok(());
    }

    if let Some((cond_part, label_part)) = line.split_once(" goto ") {
        let cond_text = cond_part.trim().strip_prefix("if").unwrap_or("").trim();
        let cond = parse_cond_header(cond_text, line_no)?;
        let label = parse_label_ref(label_part.trim(), line_no)?;
        let op_idx = ops.len();
        match cond {
            CondHeader::Flag { flag, inverted } => {
                ops.push(DataSceneOp::BranchFlag {
                    flag,
                    if_set: op_idx + 1,
                    if_clear: op_idx + 1,
                });
                pending.push(PendingJump::BranchFlagTrue {
                    op_idx,
                    inverted,
                    label,
                    line: line_no,
                });
            }
            CondHeader::Party { who, inverted } => {
                ops.push(DataSceneOp::BranchIfPartyMember {
                    who,
                    if_present: op_idx + 1,
                    if_absent: op_idx + 1,
                });
                pending.push(PendingJump::BranchPartyTrue {
                    op_idx,
                    inverted,
                    label,
                    line: line_no,
                });
            }
        }
        return Ok(());
    }

    Err(SceneScriptError::new(
        line_no,
        "expected `if [not] flag(<bank>:<id>) {` or `if [not] flag(<bank>:<id>) goto @label`",
    ))
}

fn close_if_block(
    blocks: &mut Vec<IfBlock>,
    ops: &mut [DataSceneOp],
    line_no: usize,
) -> Result<(), SceneScriptError> {
    let block = blocks
        .pop()
        .ok_or_else(|| SceneScriptError::new(line_no, "unmatched `}` without opening `if {`"))?;
    let end_idx = ops.len();
    if let Some(else_jmp) = block.else_jump_op {
        patch_jump_target(&mut ops[else_jmp], end_idx);
    } else {
        patch_if_false_target(&mut ops[block.cond_op], &block.cond_kind, end_idx);
    }
    Ok(())
}

fn enter_else_block(
    blocks: &mut [IfBlock],
    ops: &mut Vec<DataSceneOp>,
    line_no: usize,
) -> Result<(), SceneScriptError> {
    let block = blocks.last_mut().ok_or_else(|| {
        SceneScriptError::new(line_no, "unmatched `} else {` without opening `if {`")
    })?;
    if block.else_jump_op.is_some() {
        return Err(SceneScriptError::new(
            line_no,
            "duplicate `else` branch for the same `if` block",
        ));
    }
    let jmp_idx = ops.len();
    ops.push(DataSceneOp::Jump { to: jmp_idx + 1 });
    let else_target = ops.len();
    patch_if_false_target(&mut ops[block.cond_op], &block.cond_kind, else_target);
    block.else_jump_op = Some(jmp_idx);
    Ok(())
}

fn patch_jump_target(op: &mut DataSceneOp, target: usize) {
    if let DataSceneOp::Jump { to } = op {
        *to = target;
    }
}

fn patch_if_false_target(op: &mut DataSceneOp, kind: &BlockCondition, false_target: usize) {
    match (op, kind) {
        (
            DataSceneOp::BranchFlag {
                if_set, if_clear, ..
            },
            BlockCondition::Flag { inverted },
        ) => {
            if *inverted {
                *if_set = false_target;
            } else {
                *if_clear = false_target;
            }
        }
        (
            DataSceneOp::BranchIfPartyMember {
                if_present,
                if_absent,
                ..
            },
            BlockCondition::Party { inverted },
        ) => {
            if *inverted {
                *if_present = false_target;
            } else {
                *if_absent = false_target;
            }
        }
        _ => {}
    }
}

fn resolve_pending_jumps(
    ops: &mut [DataSceneOp],
    labels: &BTreeMap<String, usize>,
    pending: &[PendingJump],
) -> Result<(), SceneScriptError> {
    let ops_len = ops.len();
    let lookup = |label: &str, line: usize| -> Result<usize, SceneScriptError> {
        let &target = labels
            .get(label)
            .ok_or_else(|| SceneScriptError::new(line, format!("undefined label `@{label}`")))?;
        if target >= ops_len {
            return Err(SceneScriptError::new(
                line,
                format!("label `@{label}` points past the final instruction"),
            ));
        }
        Ok(target)
    };

    for item in pending {
        match item {
            PendingJump::Jump {
                op_idx,
                label,
                line,
            } => {
                let target = lookup(label, *line)?;
                if let DataSceneOp::Jump { to } = &mut ops[*op_idx] {
                    *to = target;
                }
            }
            PendingJump::BranchFlagTrue {
                op_idx,
                inverted,
                label,
                line,
            } => {
                let target = lookup(label, *line)?;
                let fallthrough = op_idx + 1;
                if let DataSceneOp::BranchFlag {
                    if_set, if_clear, ..
                } = &mut ops[*op_idx]
                {
                    if *inverted {
                        *if_set = fallthrough;
                        *if_clear = target;
                    } else {
                        *if_set = target;
                        *if_clear = fallthrough;
                    }
                }
            }
            PendingJump::BranchPartyTrue {
                op_idx,
                inverted,
                label,
                line,
            } => {
                let target = lookup(label, *line)?;
                let fallthrough = op_idx + 1;
                if let DataSceneOp::BranchIfPartyMember {
                    if_present,
                    if_absent,
                    ..
                } = &mut ops[*op_idx]
                {
                    if *inverted {
                        *if_present = fallthrough;
                        *if_absent = target;
                    } else {
                        *if_present = target;
                        *if_absent = fallthrough;
                    }
                }
            }
            PendingJump::BranchChoice {
                op_idx,
                yes,
                no,
                line,
            } => {
                let y = lookup(yes, *line)?;
                let n = lookup(no, *line)?;
                if let DataSceneOp::BranchChoice { if_yes, if_no } = &mut ops[*op_idx] {
                    *if_yes = y;
                    *if_no = n;
                }
            }
            PendingJump::BranchDialogueEnd {
                op_idx,
                label,
                line,
            } => {
                let target = lookup(label, *line)?;
                if let DataSceneOp::BranchDialogueEnd { if_ended } = &mut ops[*op_idx] {
                    *if_ended = target;
                }
            }
            PendingJump::BranchMoneyBelow {
                op_idx,
                below,
                not,
                line,
            } => {
                let b = lookup(below, *line)?;
                let n = lookup(not, *line)?;
                if let DataSceneOp::BranchIfMoneyBelow {
                    if_below, if_not, ..
                } = &mut ops[*op_idx]
                {
                    *if_below = b;
                    *if_not = n;
                }
            }
            PendingJump::BranchInventoryFull {
                op_idx,
                full,
                not,
                line,
            } => {
                let f = lookup(full, *line)?;
                let n = lookup(not, *line)?;
                if let DataSceneOp::BranchIfInventoryFull { if_full, if_not } = &mut ops[*op_idx] {
                    *if_full = f;
                    *if_not = n;
                }
            }
            PendingJump::BranchVehicle {
                op_idx,
                mounted,
                on_foot,
                line,
            } => {
                let m = lookup(mounted, *line)?;
                let f = lookup(on_foot, *line)?;
                if let DataSceneOp::BranchIfVehicle {
                    if_mounted,
                    if_on_foot,
                } = &mut ops[*op_idx]
                {
                    *if_mounted = m;
                    *if_on_foot = f;
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_scene::{DataDirection, DataFlag, DataFlagBank};

    #[test]
    fn compiles_comments_labels_and_nested_if_else_blocks() {
        let src = r#"
            # Example custom mod cutscene
            scene 0x0120
            name "Sandstorm Welcome"
            target_map 0x0010

            if flag(event:0x10) {
                dialogue 1
            } else {
                fade_out
                dialogue 0 cutscene
                set_flag event:0x10
                fade_in
            }

            if not party(1) goto @done
            face leader down
            play_sound 0x81

            @done:
            end
        "#;

        let program = parse_scene_script(src).expect("compile scene script");
        assert_eq!(program.event_id, 0x0120);
        assert_eq!(program.name, "Sandstorm Welcome");
        assert_eq!(program.target_map, Some(0x0010));
        assert!(matches!(
            program.ops[0],
            DataSceneOp::BranchFlag {
                flag: DataFlag {
                    bank: DataFlagBank::Event,
                    id: 0x10
                },
                if_set: 1,
                if_clear: 3,
            }
        ));
        assert!(matches!(program.ops[2], DataSceneOp::Jump { to: 7 }));
        assert!(matches!(
            program.ops[7],
            DataSceneOp::BranchIfPartyMember {
                who: 1,
                if_present: 8,
                if_absent: 10,
            }
        ));
        assert!(matches!(
            program.ops[8],
            DataSceneOp::Face {
                facing: DataDirection::Down,
                ..
            }
        ));
        assert_eq!(program.ops[10], DataSceneOp::End);
    }

    #[test]
    fn backward_goto_and_append_end_are_supported() {
        let src = r#"
            scene 55
            @retry:
            wait 4
            if not flag(temp:1) goto @retry
        "#;
        let program = parse_scene_script(src).expect("compile backward jump");
        assert_eq!(program.name, "script_0x0037");
        assert!(matches!(
            program.ops[1],
            DataSceneOp::BranchFlag {
                if_set: 2,
                if_clear: 0,
                ..
            }
        ));
        assert_eq!(program.ops[2], DataSceneOp::End);
    }

    #[test]
    fn reports_line_numbers_on_errors() {
        let missing_label = "scene 1\ngoto @missing\nend\n";
        let err = parse_scene_script(missing_label).expect_err("undefined label");
        assert_eq!(err.line, 2);
        assert!(err.message.contains("@missing"));

        let unclosed_if = "scene 1\nif flag(event:1) {\nwait 1\n";
        let err = parse_scene_script(unclosed_if).expect_err("unclosed block");
        assert_eq!(err.line, 2);

        let bad_stmt = "scene 1\nfly_to_dezolis 99\n";
        let err = parse_scene_script(bad_stmt).expect_err("unknown op");
        assert_eq!(err.line, 2);
    }
}
