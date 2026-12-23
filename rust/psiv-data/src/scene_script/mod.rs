//! Human-readable line-based scene script compiler (`scenes/*.script`) lowering
//! to [`crate::DataSceneProgram`].

use std::collections::BTreeMap;
use std::fmt;

use crate::data_scene::{DATA_SCENE_FORMAT_VERSION, DataSceneOp, DataSceneProgram};
use crate::diagnostics::{Diagnostic, SourceSpan, ValidationReport, suggest_closest};

mod ops;
mod parse;
mod symbols;

pub use symbols::SceneSymbolTable;

use ops::compile_op;
use parse::{
    CondHeader, ParseResult, expect_argc, first_non_ws_col, parse_cond_header, parse_label_ref,
    parse_map_id, parse_u16, strip_comment, tokenize_spanned, validate_label_name,
};

/// A compiled scene program paired with per-op 1-based source spans for
/// downstream pack cross-reference diagnostics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpannedSceneProgram {
    /// Compiled scene program.
    pub program: DataSceneProgram,
    /// Per-instruction source span aligned 1:1 with `program.ops`.
    pub op_spans: Vec<Option<SourceSpan>>,
}

/// Error produced when compiling a `.script` scene file via [`parse_scene_script`].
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
        span: SourceSpan,
    },
    BranchFlagTrue {
        op_idx: usize,
        inverted: bool,
        label: String,
        span: SourceSpan,
    },
    BranchPartyTrue {
        op_idx: usize,
        inverted: bool,
        label: String,
        span: SourceSpan,
    },
    BranchModFlagTrue {
        op_idx: usize,
        inverted: bool,
        label: String,
        span: SourceSpan,
    },
    BranchModFlag {
        op_idx: usize,
        if_set: String,
        set_span: SourceSpan,
        if_clear: String,
        clear_span: SourceSpan,
    },
    BranchModVarTrue {
        op_idx: usize,
        inverted: bool,
        label: String,
        span: SourceSpan,
    },
    BranchModVar {
        op_idx: usize,
        if_true: String,
        true_span: SourceSpan,
        if_false: String,
        false_span: SourceSpan,
    },
    BranchChoice {
        op_idx: usize,
        yes: String,
        yes_span: SourceSpan,
        no: String,
        no_span: SourceSpan,
    },
    BranchDialogueEnd {
        op_idx: usize,
        label: String,
        span: SourceSpan,
    },
    BranchMoneyBelow {
        op_idx: usize,
        below: String,
        below_span: SourceSpan,
        not: String,
        not_span: SourceSpan,
    },
    BranchInventoryFull {
        op_idx: usize,
        full: String,
        full_span: SourceSpan,
        not: String,
        not_span: SourceSpan,
    },
    BranchVehicle {
        op_idx: usize,
        mounted: String,
        mounted_span: SourceSpan,
        on_foot: String,
        on_foot_span: SourceSpan,
    },
}

#[derive(Debug, Clone)]
enum BlockCondition {
    Flag { inverted: bool },
    Party { inverted: bool },
    ModFlag { inverted: bool },
    ModVar { inverted: bool },
}

#[derive(Debug, Clone)]
struct IfBlock {
    cond_op: usize,
    cond_kind: BlockCondition,
    else_jump_op: Option<usize>,
    open_span: SourceSpan,
}

/// Compile a human-readable `.script` scene source into a [`DataSceneProgram`].
///
/// `#` comments and blank lines are ignored. Scripts require a `scene <u16>`
/// header directive, accept optional `name "..."` and `target_map <u16>` / `map <u16>`,
/// and support `@label:` declarations, `goto @label`, `if [not] flag(<bank>:<id>) goto @label`,
/// structured `if ... { ... } [else { ... }]` blocks, and typed scene statements.
pub fn parse_scene_script(source: &str) -> Result<DataSceneProgram, SceneScriptError> {
    parse_scene_script_with_symbols(source, None)
}

/// Compile a `.script` scene source with an optional compile-time [`SceneSymbolTable`],
/// returning the first error as [`SceneScriptError`].
pub fn parse_scene_script_with_symbols(
    source: &str,
    symbols: Option<&SceneSymbolTable>,
) -> Result<DataSceneProgram, SceneScriptError> {
    let (spanned, report) = parse_scene_script_spanned_with_symbols(source, "<script>", symbols);
    if let Some(first_err) = report.errors().next() {
        let line = first_err.span.as_ref().map_or(1, |s| s.line);
        return Err(SceneScriptError::new(line, first_err.message.clone()));
    }
    Ok(spanned
        .expect("error-free spanned parse must yield a program")
        .program)
}

/// Compile a `.script` scene source into a [`SpannedSceneProgram`], recovering
/// across lines to collect multiple diagnostics in a single [`ValidationReport`].
#[must_use]
pub fn parse_scene_script_spanned(
    source: &str,
    file: &str,
) -> (Option<SpannedSceneProgram>, ValidationReport) {
    parse_scene_script_spanned_with_symbols(source, file, None)
}

/// Compile a `.script` scene source with optional compile-time symbolic ID
/// aliases, recovering across lines to collect multiple diagnostics.
#[must_use]
pub fn parse_scene_script_spanned_with_symbols(
    source: &str,
    file: &str,
    symbols: Option<&SceneSymbolTable>,
) -> (Option<SpannedSceneProgram>, ValidationReport) {
    let mut report = ValidationReport::new();
    let mut event_id: Option<u16> = None;
    let mut name: Option<String> = None;
    let mut target_map: Option<u16> = None;
    let mut ops: Vec<DataSceneOp> = Vec::new();
    let mut op_spans: Vec<Option<SourceSpan>> = Vec::new();
    let mut labels: BTreeMap<String, usize> = BTreeMap::new();
    let mut pending: Vec<PendingJump> = Vec::new();
    let mut blocks: Vec<IfBlock> = Vec::new();

    for (zero_idx, raw_line) in source.lines().enumerate() {
        let line_no = zero_idx + 1;
        let uncommented = strip_comment(raw_line);
        let stripped = uncommented.trim();
        if stripped.is_empty() {
            continue;
        }
        let col = first_non_ws_col(uncommented);
        let line_span = SourceSpan::new(file, line_no, col, stripped.chars().count().max(1));

        if let Some(after_brace) = stripped.strip_prefix('}') {
            let rest = after_brace.trim();
            if rest.is_empty() {
                if let Err(diag) = close_if_block(&mut blocks, &mut ops, line_span) {
                    report.push(*diag);
                }
                continue;
            }
            if let Some(else_rest) = rest.strip_prefix("else")
                && else_rest.trim() == "{"
            {
                if let Err(diag) = enter_else_block(&mut blocks, &mut ops, &mut op_spans, line_span)
                {
                    report.push(*diag);
                }
                continue;
            }
            report.push(
                Diagnostic::error(
                    "scene.unexpected_tokens",
                    format!("unexpected trailing tokens after `}}`: `{rest}`"),
                )
                .with_span(line_span),
            );
            continue;
        }

        if let Some(else_rest) = stripped.strip_prefix("else")
            && else_rest.trim() == "{"
        {
            if let Err(diag) = enter_else_block(&mut blocks, &mut ops, &mut op_spans, line_span) {
                report.push(*diag);
            }
            continue;
        }

        if let Some(rest) = stripped.strip_prefix('@') {
            if let Some(label_name) = rest.strip_suffix(':') {
                let label = label_name.trim();
                if let Err(diag) = validate_label_name(label, line_span.clone()) {
                    report.push(*diag);
                } else if labels.insert(label.to_owned(), ops.len()).is_some() {
                    report.push(
                        Diagnostic::error(
                            "scene.duplicate_label",
                            format!("duplicate label `@{label}`"),
                        )
                        .with_span(line_span),
                    );
                }
                continue;
            }
            report.push(
                Diagnostic::error(
                    "scene.invalid_label",
                    "label declaration must end with `:` (e.g. `@loop:`)",
                )
                .with_span(line_span),
            );
            continue;
        }

        if stripped.starts_with("if ") || stripped.starts_with("if\t") {
            if let Err(diag) = compile_if_statement(
                stripped,
                line_span,
                &mut ops,
                &mut op_spans,
                &mut pending,
                &mut blocks,
            ) {
                report.push(*diag);
            }
            continue;
        }

        let tokens = match tokenize_spanned(uncommented, file, line_no) {
            Ok(toks) => toks,
            Err(diag) => {
                report.push(*diag);
                continue;
            }
        };
        if tokens.is_empty() {
            continue;
        }
        let head = &tokens[0];
        let args = &tokens[1..];
        match head.text.as_str() {
            "scene" => {
                if let Err(diag) = expect_argc(head, args, 1, file, line_no) {
                    report.push(*diag);
                    continue;
                }
                match parse_u16(&args[0].text, args[0].span(file, line_no)) {
                    Ok(id) => {
                        if event_id.replace(id).is_some() {
                            report.push(
                                Diagnostic::error(
                                    "scene.duplicate_header",
                                    "duplicate `scene` header directive",
                                )
                                .with_span(head.span(file, line_no)),
                            );
                        }
                    }
                    Err(diag) => report.push(*diag),
                }
            }
            "name" => {
                if let Err(diag) = expect_argc(head, args, 1, file, line_no) {
                    report.push(*diag);
                    continue;
                }
                if args[0].text.trim().is_empty() {
                    report.push(
                        Diagnostic::error("scene.empty_name", "scene `name` must not be empty")
                            .with_span(args[0].span(file, line_no)),
                    );
                } else {
                    name = Some(args[0].text.clone());
                }
            }
            "target_map" | "map" => {
                if let Err(diag) = expect_argc(head, args, 1, file, line_no) {
                    report.push(*diag);
                    continue;
                }
                match parse_map_id(&args[0], file, line_no, symbols) {
                    Ok(map_id) => target_map = Some(map_id),
                    Err(diag) => report.push(*diag),
                }
            }
            _ => {
                if let Err(diag) = compile_op(
                    head,
                    args,
                    file,
                    line_no,
                    line_span,
                    symbols,
                    &mut ops,
                    &mut op_spans,
                    &mut pending,
                ) {
                    report.push(*diag);
                }
            }
        }
    }

    for open in blocks.into_iter().rev() {
        report.push(
            Diagnostic::error(
                "scene.unclosed_block",
                "unclosed `if { ... }` block (missing `}`)",
            )
            .with_span(open.open_span),
        );
    }

    if event_id.is_none() {
        report.push(
            Diagnostic::error(
                "scene.missing_header",
                "missing required `scene <id>` header directive",
            )
            .with_span(SourceSpan::new(file, 1, 1, 1)),
        );
    }

    if ops.is_empty()
        || !matches!(
            ops.last(),
            Some(DataSceneOp::End | DataSceneOp::Return { .. })
        )
    {
        ops.push(DataSceneOp::End);
        op_spans.push(None);
    }

    resolve_pending_jumps(&mut ops, &labels, &pending, &mut report);

    if report.has_errors() {
        return (None, report);
    }

    let event_id = event_id.expect("missing event_id would have recorded an error");
    let scene_name = name.unwrap_or_else(|| format!("script_0x{event_id:04X}"));
    let program = DataSceneProgram {
        format_version: DATA_SCENE_FORMAT_VERSION,
        name: scene_name,
        event_id,
        target_map,
        ops,
    };
    (Some(SpannedSceneProgram { program, op_spans }), report)
}

fn compile_if_statement(
    line: &str,
    line_span: SourceSpan,
    ops: &mut Vec<DataSceneOp>,
    op_spans: &mut Vec<Option<SourceSpan>>,
    pending: &mut Vec<PendingJump>,
    blocks: &mut Vec<IfBlock>,
) -> ParseResult<()> {
    if let Some(head) = line.strip_suffix('{') {
        let cond_text = head.trim().strip_prefix("if").unwrap_or("").trim();
        let cond = parse_cond_header(cond_text, line_span.clone())?;
        let op_idx = ops.len();
        match cond {
            CondHeader::Flag { flag, inverted } => {
                ops.push(DataSceneOp::BranchFlag {
                    flag,
                    if_set: op_idx + 1,
                    if_clear: op_idx + 1,
                });
                op_spans.push(Some(line_span.clone()));
                blocks.push(IfBlock {
                    cond_op: op_idx,
                    cond_kind: BlockCondition::Flag { inverted },
                    else_jump_op: None,
                    open_span: line_span,
                });
            }
            CondHeader::Party { who, inverted } => {
                ops.push(DataSceneOp::BranchIfPartyMember {
                    who,
                    if_present: op_idx + 1,
                    if_absent: op_idx + 1,
                });
                op_spans.push(Some(line_span.clone()));
                blocks.push(IfBlock {
                    cond_op: op_idx,
                    cond_kind: BlockCondition::Party { inverted },
                    else_jump_op: None,
                    open_span: line_span,
                });
            }
            CondHeader::ModFlag { key, inverted } => {
                ops.push(DataSceneOp::BranchModFlag {
                    key,
                    if_set: op_idx + 1,
                    if_clear: op_idx + 1,
                });
                op_spans.push(Some(line_span.clone()));
                blocks.push(IfBlock {
                    cond_op: op_idx,
                    cond_kind: BlockCondition::ModFlag { inverted },
                    else_jump_op: None,
                    open_span: line_span,
                });
            }
            CondHeader::ModVar {
                key,
                cmp,
                value,
                inverted,
            } => {
                ops.push(DataSceneOp::BranchModVar {
                    key,
                    cmp,
                    value,
                    if_true: op_idx + 1,
                    if_false: op_idx + 1,
                });
                op_spans.push(Some(line_span.clone()));
                blocks.push(IfBlock {
                    cond_op: op_idx,
                    cond_kind: BlockCondition::ModVar { inverted },
                    else_jump_op: None,
                    open_span: line_span,
                });
            }
        }
        return Ok(());
    }

    if let Some((cond_part, label_part)) = line.split_once(" goto ") {
        let cond_text = cond_part.trim().strip_prefix("if").unwrap_or("").trim();
        let cond = parse_cond_header(cond_text, line_span.clone())?;
        let label_trimmed = label_part.trim();
        let label_offset = cond_part.chars().count()
            + " goto ".len()
            + label_part.chars().take_while(|c| c.is_whitespace()).count();
        let label_span = SourceSpan::new(
            line_span.file.clone(),
            line_span.line,
            line_span.col + label_offset,
            label_trimmed.chars().count().max(1),
        );
        let label = parse_label_ref(label_trimmed, label_span.clone())?;
        let op_idx = ops.len();
        match cond {
            CondHeader::Flag { flag, inverted } => {
                ops.push(DataSceneOp::BranchFlag {
                    flag,
                    if_set: op_idx + 1,
                    if_clear: op_idx + 1,
                });
                op_spans.push(Some(line_span));
                pending.push(PendingJump::BranchFlagTrue {
                    op_idx,
                    inverted,
                    label,
                    span: label_span,
                });
            }
            CondHeader::Party { who, inverted } => {
                ops.push(DataSceneOp::BranchIfPartyMember {
                    who,
                    if_present: op_idx + 1,
                    if_absent: op_idx + 1,
                });
                op_spans.push(Some(line_span));
                pending.push(PendingJump::BranchPartyTrue {
                    op_idx,
                    inverted,
                    label,
                    span: label_span,
                });
            }
            CondHeader::ModFlag { key, inverted } => {
                ops.push(DataSceneOp::BranchModFlag {
                    key,
                    if_set: op_idx + 1,
                    if_clear: op_idx + 1,
                });
                op_spans.push(Some(line_span));
                pending.push(PendingJump::BranchModFlagTrue {
                    op_idx,
                    inverted,
                    label,
                    span: label_span,
                });
            }
            CondHeader::ModVar {
                key,
                cmp,
                value,
                inverted,
            } => {
                ops.push(DataSceneOp::BranchModVar {
                    key,
                    cmp,
                    value,
                    if_true: op_idx + 1,
                    if_false: op_idx + 1,
                });
                op_spans.push(Some(line_span));
                pending.push(PendingJump::BranchModVarTrue {
                    op_idx,
                    inverted,
                    label,
                    span: label_span,
                });
            }
        }
        return Ok(());
    }

    Err(Box::new(
        Diagnostic::error(
            "scene.invalid_if",
            "expected `if [not] flag(<bank>:<id>) {` or `if [not] flag(<bank>:<id>) goto @label`",
        )
        .with_span(line_span),
    ))
}

fn close_if_block(
    blocks: &mut Vec<IfBlock>,
    ops: &mut [DataSceneOp],
    span: SourceSpan,
) -> ParseResult<()> {
    let block = blocks.pop().ok_or_else(|| {
        Box::new(
            Diagnostic::error(
                "scene.unmatched_brace",
                "unmatched `}` without opening `if {`",
            )
            .with_span(span),
        )
    })?;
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
    op_spans: &mut Vec<Option<SourceSpan>>,
    span: SourceSpan,
) -> ParseResult<()> {
    let block = blocks.last_mut().ok_or_else(|| {
        Box::new(
            Diagnostic::error(
                "scene.unmatched_else",
                "unmatched `} else {` without opening `if {`",
            )
            .with_span(span.clone()),
        )
    })?;
    if block.else_jump_op.is_some() {
        return Err(Box::new(
            Diagnostic::error(
                "scene.duplicate_else",
                "duplicate `else` branch for the same `if` block",
            )
            .with_span(span),
        ));
    }
    let jmp_idx = ops.len();
    ops.push(DataSceneOp::Jump { to: jmp_idx + 1 });
    op_spans.push(Some(span));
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
        (
            DataSceneOp::BranchModFlag {
                if_set, if_clear, ..
            },
            BlockCondition::ModFlag { inverted },
        ) => {
            if *inverted {
                *if_set = false_target;
            } else {
                *if_clear = false_target;
            }
        }
        (
            DataSceneOp::BranchModVar {
                if_true, if_false, ..
            },
            BlockCondition::ModVar { inverted },
        ) => {
            if *inverted {
                *if_true = false_target;
            } else {
                *if_false = false_target;
            }
        }
        _ => {}
    }
}

fn resolve_pending_jumps(
    ops: &mut [DataSceneOp],
    labels: &BTreeMap<String, usize>,
    pending: &[PendingJump],
    report: &mut ValidationReport,
) {
    let ops_len = ops.len();
    let mut lookup = |label: &str, span: &SourceSpan| -> Option<usize> {
        let Some(&target) = labels.get(label) else {
            let hint = suggest_closest(label, labels.keys().map(String::as_str))
                .map(|s| format!("did you mean `@{s}`?"));
            report.push(
                Diagnostic::error(
                    "scene.undefined_label",
                    format!("undefined label `@{label}`"),
                )
                .with_span(span.clone())
                .with_optional_hint(hint),
            );
            return None;
        };
        if target >= ops_len {
            report.push(
                Diagnostic::error(
                    "scene.label_out_of_bounds",
                    format!("label `@{label}` points past the final instruction"),
                )
                .with_span(span.clone()),
            );
            return None;
        }
        Some(target)
    };

    for item in pending {
        match item {
            PendingJump::Jump {
                op_idx,
                label,
                span,
            } => {
                if let Some(target) = lookup(label, span)
                    && let DataSceneOp::Jump { to } = &mut ops[*op_idx]
                {
                    *to = target;
                }
            }
            PendingJump::BranchFlagTrue {
                op_idx,
                inverted,
                label,
                span,
            } => {
                if let Some(target) = lookup(label, span) {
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
            }
            PendingJump::BranchPartyTrue {
                op_idx,
                inverted,
                label,
                span,
            } => {
                if let Some(target) = lookup(label, span) {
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
            }
            PendingJump::BranchModFlagTrue {
                op_idx,
                inverted,
                label,
                span,
            } => {
                if let Some(target) = lookup(label, span) {
                    let fallthrough = op_idx + 1;
                    if let DataSceneOp::BranchModFlag {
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
            }
            PendingJump::BranchModFlag {
                op_idx,
                if_set,
                set_span,
                if_clear,
                clear_span,
            } => {
                let s = lookup(if_set, set_span);
                let c = lookup(if_clear, clear_span);
                if let (Some(s), Some(c)) = (s, c)
                    && let DataSceneOp::BranchModFlag {
                        if_set, if_clear, ..
                    } = &mut ops[*op_idx]
                {
                    *if_set = s;
                    *if_clear = c;
                }
            }
            PendingJump::BranchModVarTrue {
                op_idx,
                inverted,
                label,
                span,
            } => {
                if let Some(target) = lookup(label, span) {
                    let fallthrough = op_idx + 1;
                    if let DataSceneOp::BranchModVar {
                        if_true, if_false, ..
                    } = &mut ops[*op_idx]
                    {
                        if *inverted {
                            *if_true = fallthrough;
                            *if_false = target;
                        } else {
                            *if_true = target;
                            *if_false = fallthrough;
                        }
                    }
                }
            }
            PendingJump::BranchModVar {
                op_idx,
                if_true,
                true_span,
                if_false,
                false_span,
            } => {
                let t = lookup(if_true, true_span);
                let f = lookup(if_false, false_span);
                if let (Some(t), Some(f)) = (t, f)
                    && let DataSceneOp::BranchModVar {
                        if_true, if_false, ..
                    } = &mut ops[*op_idx]
                {
                    *if_true = t;
                    *if_false = f;
                }
            }
            PendingJump::BranchChoice {
                op_idx,
                yes,
                yes_span,
                no,
                no_span,
            } => {
                let y = lookup(yes, yes_span);
                let n = lookup(no, no_span);
                if let (Some(y), Some(n)) = (y, n)
                    && let DataSceneOp::BranchChoice { if_yes, if_no } = &mut ops[*op_idx]
                {
                    *if_yes = y;
                    *if_no = n;
                }
            }
            PendingJump::BranchDialogueEnd {
                op_idx,
                label,
                span,
            } => {
                if let Some(target) = lookup(label, span)
                    && let DataSceneOp::BranchDialogueEnd { if_ended } = &mut ops[*op_idx]
                {
                    *if_ended = target;
                }
            }
            PendingJump::BranchMoneyBelow {
                op_idx,
                below,
                below_span,
                not,
                not_span,
            } => {
                let b = lookup(below, below_span);
                let n = lookup(not, not_span);
                if let (Some(b), Some(n)) = (b, n)
                    && let DataSceneOp::BranchIfMoneyBelow {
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
                full_span,
                not,
                not_span,
            } => {
                let f = lookup(full, full_span);
                let n = lookup(not, not_span);
                if let (Some(f), Some(n)) = (f, n)
                    && let DataSceneOp::BranchIfInventoryFull { if_full, if_not } =
                        &mut ops[*op_idx]
                {
                    *if_full = f;
                    *if_not = n;
                }
            }
            PendingJump::BranchVehicle {
                op_idx,
                mounted,
                mounted_span,
                on_foot,
                on_foot_span,
            } => {
                let m = lookup(mounted, mounted_span);
                let f = lookup(on_foot, on_foot_span);
                if let (Some(m), Some(f)) = (m, f)
                    && let DataSceneOp::BranchIfVehicle {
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
}

#[cfg(test)]
mod tests;
