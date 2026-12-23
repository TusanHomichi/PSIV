//! Spanned lexical and operand parsing helpers for [`super`].

use crate::data_scene::{
    DataActorRef, DataAxis, DataDialogueSource, DataDialogueWindow, DataDirection, DataFlag,
    DataFlagBank, DataModVarCmp,
};
use crate::diagnostics::{Diagnostic, SourceSpan, suggest_closest};
use crate::mods::validate_mod_state_key;

use super::symbols::SceneSymbolTable;

const DIRECTIONS: &[&str] = &["up", "down", "left", "right"];
const AXES: &[&str] = &["x", "y"];
const FLAG_BANKS: &[&str] = &["event", "temp", "town"];
const DIALOGUE_WINDOWS: &[&str] = &[
    "standard",
    "retained",
    "cutscene",
    "cutscene3",
    "ending_intro",
    "ending",
    "cutscene5",
    "inline",
];

/// A lexed token carrying its 1-based column and character width on its source line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SpannedToken {
    pub text: String,
    pub col: usize,
    pub len: usize,
}

impl SpannedToken {
    pub(super) fn span(&self, file: &str, line: usize) -> SourceSpan {
        SourceSpan::new(file, line, self.col, self.len)
    }
}

pub(super) enum CondHeader {
    Flag {
        flag: DataFlag,
        inverted: bool,
    },
    Party {
        who: u8,
        inverted: bool,
    },
    ModFlag {
        key: String,
        inverted: bool,
    },
    ModVar {
        key: String,
        cmp: DataModVarCmp,
        value: i64,
        inverted: bool,
    },
}

pub(super) type ParseResult<T> = Result<T, Box<Diagnostic>>;

pub(super) fn parse_cond_header(text: &str, span: SourceSpan) -> ParseResult<CondHeader> {
    let (inverted, rest) = if let Some(after) = text.strip_prefix("not ") {
        (true, after.trim())
    } else if let Some(after) = text.strip_prefix("not\t") {
        (true, after.trim())
    } else if let Some(after) = text.strip_prefix('!') {
        (true, after.trim())
    } else {
        (false, text.trim())
    };

    if let Some(inner) = strip_call(rest, "flag") {
        return Ok(CondHeader::Flag {
            flag: parse_flag(inner, span)?,
            inverted,
        });
    }
    if let Some(inner) = strip_call(rest, "party") {
        return Ok(CondHeader::Party {
            who: parse_u8(inner.trim(), span)?,
            inverted,
        });
    }
    if let Some(inner) = strip_call(rest, "mod_flag") {
        return Ok(CondHeader::ModFlag {
            key: parse_mod_key(inner.trim(), span)?,
            inverted,
        });
    }
    if let Some(inner) = strip_call(rest, "mod_var") {
        let parts: Vec<&str> = inner.split_whitespace().collect();
        if parts.len() != 3 {
            return Err(Box::new(
                Diagnostic::error(
                    "scene.invalid_condition",
                    format!(
                        "invalid mod_var condition `mod_var({inner})`; expected `mod_var(<mod_id>:<name> <op> <i64>)`"
                    ),
                )
                .with_span(span),
            ));
        }
        return Ok(CondHeader::ModVar {
            key: parse_mod_key(parts[0], span.clone())?,
            cmp: parse_mod_var_cmp(parts[1], span.clone())?,
            value: parse_i64(parts[2], span)?,
            inverted,
        });
    }
    Err(Box::new(
        Diagnostic::error(
            "scene.invalid_condition",
            format!(
                "unsupported condition `{rest}`; expected `flag(<bank>:<id>)`, `party(<id>)`, `mod_flag(<mod_id>:<name>)`, or `mod_var(<mod_id>:<name> <op> <i64>)`"
            ),
        )
        .with_span(span),
    ))
}

pub(super) fn strip_call<'a>(text: &'a str, fn_name: &str) -> Option<&'a str> {
    let after = text.strip_prefix(fn_name)?.trim_start();
    after.strip_prefix('(')?.strip_suffix(')')
}

pub(super) fn strip_comment(line: &str) -> &str {
    let mut in_quotes = false;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' if in_quotes => escaped = true,
            '"' => in_quotes = !in_quotes,
            '#' if !in_quotes => return &line[..idx],
            _ => {}
        }
    }
    line
}

pub(super) fn first_non_ws_col(line: &str) -> usize {
    line.chars().take_while(|c| c.is_whitespace()).count() + 1
}

pub(super) fn tokenize_spanned(
    line: &str,
    file: &str,
    line_no: usize,
) -> ParseResult<Vec<SpannedToken>> {
    let mut tokens = Vec::new();
    let mut chars = line.chars().enumerate().peekable();
    while let Some(&(char_idx, ch)) = chars.peek() {
        if ch.is_whitespace() || ch == ',' {
            chars.next();
            continue;
        }
        let col = char_idx + 1;
        if ch == '"' {
            chars.next();
            let mut buf = String::new();
            let mut closed = false;
            let mut end_idx = char_idx + 1;
            while let Some((idx, c)) = chars.next() {
                end_idx = idx + 1;
                if c == '\\' {
                    let Some((esc_idx, next)) = chars.next() else {
                        return Err(Box::new(
                            Diagnostic::error(
                                "scene.unterminated_escape",
                                "unterminated escape in string literal",
                            )
                            .with_span(SourceSpan::new(
                                file,
                                line_no,
                                col,
                                end_idx - char_idx,
                            )),
                        ));
                    };
                    end_idx = esc_idx + 1;
                    match next {
                        'n' => buf.push('\n'),
                        '"' => buf.push('"'),
                        '\\' => buf.push('\\'),
                        other => buf.push(other),
                    }
                } else if c == '"' {
                    closed = true;
                    break;
                } else {
                    buf.push(c);
                }
            }
            if !closed {
                return Err(Box::new(
                    Diagnostic::error("scene.unterminated_string", "unterminated string literal")
                        .with_span(SourceSpan::new(
                            file,
                            line_no,
                            col,
                            (end_idx - char_idx).max(1),
                        )),
                ));
            }
            tokens.push(SpannedToken {
                text: buf,
                col,
                len: (end_idx - char_idx).max(1),
            });
        } else {
            let mut buf = String::new();
            let mut end_idx = char_idx;
            while let Some(&(idx, c)) = chars.peek() {
                if c.is_whitespace() || c == ',' {
                    break;
                }
                buf.push(c);
                end_idx = idx + 1;
                chars.next();
            }
            tokens.push(SpannedToken {
                text: buf,
                col,
                len: (end_idx - char_idx).max(1),
            });
        }
    }
    Ok(tokens)
}

pub(super) fn validate_label_name(label: &str, span: SourceSpan) -> ParseResult<()> {
    if label.is_empty()
        || !label
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(Box::new(
            Diagnostic::error(
                "scene.invalid_label",
                format!("invalid label name `{label}` (use ASCII letters, digits, `_`, `-`)"),
            )
            .with_span(span),
        ));
    }
    Ok(())
}

pub(super) fn parse_label_ref(tok: &str, span: SourceSpan) -> ParseResult<String> {
    let label = tok.strip_prefix('@').ok_or_else(|| {
        Box::new(
            Diagnostic::error(
                "scene.invalid_label_ref",
                format!("expected label reference `@name`, got `{tok}`"),
            )
            .with_span(span.clone()),
        )
    })?;
    validate_label_name(label, span)?;
    Ok(label.to_owned())
}

pub(super) fn expect_argc(
    head: &SpannedToken,
    args: &[SpannedToken],
    expected: usize,
    file: &str,
    line_no: usize,
) -> ParseResult<()> {
    if args.len() != expected {
        return Err(Box::new(
            Diagnostic::error(
                "scene.wrong_arity",
                format!(
                    "`{}` expects {expected} argument(s), found {}",
                    head.text,
                    args.len()
                ),
            )
            .with_span(head.span(file, line_no)),
        ));
    }
    Ok(())
}

pub(super) fn expect_argc_range(
    head: &SpannedToken,
    args: &[SpannedToken],
    min: usize,
    max: usize,
    file: &str,
    line_no: usize,
) -> ParseResult<()> {
    if !(min..=max).contains(&args.len()) {
        return Err(Box::new(
            Diagnostic::error(
                "scene.wrong_arity",
                format!(
                    "`{}` expects {min}..={max} argument(s), found {}",
                    head.text,
                    args.len()
                ),
            )
            .with_span(head.span(file, line_no)),
        ));
    }
    Ok(())
}

pub(super) fn looks_numeric(tok: &str) -> bool {
    let trimmed = tok.trim();
    trimmed.starts_with("0x")
        || trimmed.starts_with("0X")
        || trimmed.starts_with('$')
        || trimmed.bytes().next().is_some_and(|b| b.is_ascii_digit())
}

fn parse_u64_radix(tok: &str, span: &SourceSpan) -> ParseResult<u64> {
    let trimmed = tok.trim();
    if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .or_else(|| trimmed.strip_prefix('$'))
    {
        u64::from_str_radix(hex, 16)
    } else {
        trimmed.parse::<u64>()
    }
    .map_err(|_| {
        Box::new(
            Diagnostic::error(
                "scene.invalid_integer",
                format!("invalid unsigned integer `{tok}`"),
            )
            .with_span(span.clone()),
        )
    })
}

pub(super) fn parse_u8(tok: &str, span: SourceSpan) -> ParseResult<u8> {
    u8::try_from(parse_u64_radix(tok, &span)?).map_err(|_| {
        Box::new(
            Diagnostic::error(
                "scene.integer_overflow",
                format!("value `{tok}` out of u8 range"),
            )
            .with_span(span),
        )
    })
}

pub(super) fn parse_u16(tok: &str, span: SourceSpan) -> ParseResult<u16> {
    u16::try_from(parse_u64_radix(tok, &span)?).map_err(|_| {
        Box::new(
            Diagnostic::error(
                "scene.integer_overflow",
                format!("value `{tok}` out of u16 range"),
            )
            .with_span(span),
        )
    })
}

pub(super) fn parse_u32(tok: &str, span: SourceSpan) -> ParseResult<u32> {
    u32::try_from(parse_u64_radix(tok, &span)?).map_err(|_| {
        Box::new(
            Diagnostic::error(
                "scene.integer_overflow",
                format!("value `{tok}` out of u32 range"),
            )
            .with_span(span),
        )
    })
}

pub(super) fn parse_usize(tok: &str, span: SourceSpan) -> ParseResult<usize> {
    usize::try_from(parse_u64_radix(tok, &span)?).map_err(|_| {
        Box::new(
            Diagnostic::error(
                "scene.integer_overflow",
                format!("value `{tok}` out of usize range"),
            )
            .with_span(span),
        )
    })
}

pub(super) fn parse_i32(tok: &str, span: SourceSpan) -> ParseResult<i32> {
    let trimmed = tok.trim();
    if let Some(neg) = trimmed.strip_prefix('-') {
        let abs = parse_u64_radix(neg, &span)?;
        let val = -i64::try_from(abs).map_err(|_| {
            Box::new(
                Diagnostic::error(
                    "scene.integer_overflow",
                    format!("value `{tok}` out of i32 range"),
                )
                .with_span(span.clone()),
            )
        })?;
        i32::try_from(val).map_err(|_| {
            Box::new(
                Diagnostic::error(
                    "scene.integer_overflow",
                    format!("value `{tok}` out of i32 range"),
                )
                .with_span(span),
            )
        })
    } else {
        let pos = parse_u64_radix(trimmed, &span)?;
        i32::try_from(pos).map_err(|_| {
            Box::new(
                Diagnostic::error(
                    "scene.integer_overflow",
                    format!("value `{tok}` out of i32 range"),
                )
                .with_span(span),
            )
        })
    }
}

pub(super) fn parse_map_id(
    tok: &SpannedToken,
    file: &str,
    line_no: usize,
    symbols: Option<&SceneSymbolTable>,
) -> ParseResult<u16> {
    let span = tok.span(file, line_no);
    if looks_numeric(&tok.text) {
        return parse_u16(&tok.text, span);
    }
    if let Some(sym) = symbols {
        return sym.resolve_map(&tok.text).map_err(|hint| {
            Box::new(
                Diagnostic::error(
                    "scene.unknown_symbol",
                    format!("unknown map symbol `{}`", tok.text),
                )
                .with_span(span)
                .with_optional_hint(hint.map(|s| format!("did you mean `{s}`?"))),
            )
        });
    }
    parse_u16(&tok.text, span)
}

pub(super) fn parse_item_id(
    tok: &SpannedToken,
    file: &str,
    line_no: usize,
    symbols: Option<&SceneSymbolTable>,
) -> ParseResult<u8> {
    let span = tok.span(file, line_no);
    if looks_numeric(&tok.text) {
        return parse_u8(&tok.text, span);
    }
    if let Some(sym) = symbols {
        return sym.resolve_item(&tok.text).map_err(|hint| {
            Box::new(
                Diagnostic::error(
                    "scene.unknown_symbol",
                    format!("unknown item symbol `{}`", tok.text),
                )
                .with_span(span)
                .with_optional_hint(hint.map(|s| format!("did you mean `{s}`?"))),
            )
        });
    }
    parse_u8(&tok.text, span)
}

pub(super) fn parse_sound_id(
    tok: &SpannedToken,
    file: &str,
    line_no: usize,
    symbols: Option<&SceneSymbolTable>,
) -> ParseResult<u8> {
    let span = tok.span(file, line_no);
    if looks_numeric(&tok.text) {
        return parse_u8(&tok.text, span);
    }
    if let Some(sym) = symbols {
        return sym.resolve_sound(&tok.text).map_err(|hint| {
            Box::new(
                Diagnostic::error(
                    "scene.unknown_symbol",
                    format!("unknown sound symbol `{}`", tok.text),
                )
                .with_span(span)
                .with_optional_hint(hint.map(|s| format!("did you mean `{s}`?"))),
            )
        });
    }
    parse_u8(&tok.text, span)
}

pub(super) fn parse_formation_id(
    tok: &SpannedToken,
    file: &str,
    line_no: usize,
    symbols: Option<&SceneSymbolTable>,
) -> ParseResult<u16> {
    let span = tok.span(file, line_no);
    if looks_numeric(&tok.text) {
        return parse_u16(&tok.text, span);
    }
    if let Some(sym) = symbols {
        return sym.resolve_formation(&tok.text).map_err(|hint| {
            Box::new(
                Diagnostic::error(
                    "scene.unknown_symbol",
                    format!("unknown formation symbol `{}`", tok.text),
                )
                .with_span(span)
                .with_optional_hint(hint.map(|s| format!("did you mean `{s}`?"))),
            )
        });
    }
    parse_u16(&tok.text, span)
}

pub(super) fn parse_dialogue_tree_id(
    raw: &str,
    span: SourceSpan,
    symbols: Option<&SceneSymbolTable>,
) -> ParseResult<u8> {
    if looks_numeric(raw) {
        return parse_u8(raw, span);
    }
    if let Some(sym) = symbols {
        return sym.resolve_dialogue_tree(raw).map_err(|hint| {
            Box::new(
                Diagnostic::error(
                    "scene.unknown_symbol",
                    format!("unknown dialogue tree symbol `{raw}`"),
                )
                .with_span(span)
                .with_optional_hint(hint.map(|s| format!("did you mean `{s}`?"))),
            )
        });
    }
    parse_u8(raw, span)
}

pub(super) fn parse_bool(tok: &str, span: SourceSpan) -> ParseResult<bool> {
    match tok {
        "true" | "1" | "on" | "yes" => Ok(true),
        "false" | "0" | "off" | "no" => Ok(false),
        other => Err(Box::new(
            Diagnostic::error(
                "scene.invalid_bool",
                format!("expected boolean (`true`/`false`), got `{other}`"),
            )
            .with_span(span),
        )),
    }
}

pub(super) fn parse_wait_opt(
    tok: Option<&SpannedToken>,
    file: &str,
    line_no: usize,
) -> ParseResult<bool> {
    match tok.map(|t| t.text.as_str()) {
        None | Some("wait") | Some("true") => Ok(true),
        Some("nowait") | Some("false") => Ok(false),
        Some(other) => Err(Box::new(
            Diagnostic::error(
                "scene.invalid_wait",
                format!("expected `wait` or `nowait`, got `{other}`"),
            )
            .with_span(tok.unwrap().span(file, line_no)),
        )),
    }
}

pub(super) fn parse_flag(tok: &str, span: SourceSpan) -> ParseResult<DataFlag> {
    let (bank_str, id_str) = tok
        .split_once(':')
        .or_else(|| tok.split_once(','))
        .ok_or_else(|| {
            Box::new(
                Diagnostic::error(
                    "scene.invalid_flag",
                    format!("expected flag `<bank>:<id>` (e.g. `event:0x10`), got `{tok}`"),
                )
                .with_span(span.clone()),
            )
        })?;
    let bank_trimmed = bank_str.trim();
    let bank = match bank_trimmed {
        "event" => DataFlagBank::Event,
        "temp" => DataFlagBank::Temp,
        "town" => DataFlagBank::Town,
        other => {
            return Err(Box::new(
                Diagnostic::error(
                    "scene.invalid_flag_bank",
                    format!("unknown flag bank `{other}` (use `event`, `temp`, or `town`)"),
                )
                .with_span(span)
                .with_optional_hint(
                    suggest_closest(other, FLAG_BANKS.iter().copied())
                        .map(|s| format!("did you mean `{s}`?")),
                ),
            ));
        }
    };
    let id = parse_u16(id_str.trim(), span)?;
    Ok(DataFlag { bank, id })
}

pub(super) fn parse_actor(tok: &str, span: SourceSpan) -> ParseResult<DataActorRef> {
    if tok == "leader" {
        return Ok(DataActorRef::PartyMember { slot: 0 });
    }
    let inner = if let Some(arg) = strip_call(tok, "party") {
        ("party", arg)
    } else if let Some(arg) = strip_call(tok, "npc") {
        ("npc", arg)
    } else if let Some(arg) = strip_call(tok, "char").or_else(|| strip_call(tok, "character")) {
        ("char", arg)
    } else if let Some((kind, arg)) = tok.split_once(':') {
        (kind, arg)
    } else {
        return Err(Box::new(
            Diagnostic::error(
                "scene.invalid_actor",
                format!(
                    "expected actor (`leader`, `party:<slot>`, `npc:<idx>`, `char:<id>`), got `{tok}`"
                ),
            )
            .with_span(span),
        ));
    };

    match inner.0 {
        "party" => Ok(DataActorRef::PartyMember {
            slot: parse_usize(inner.1, span)?,
        }),
        "npc" => Ok(DataActorRef::Npc {
            index: parse_usize(inner.1, span)?,
        }),
        "char" | "character" => Ok(DataActorRef::Character {
            id: parse_u8(inner.1, span)?,
        }),
        other => Err(Box::new(
            Diagnostic::error(
                "scene.invalid_actor_kind",
                format!("unknown actor kind `{other}`"),
            )
            .with_span(span)
            .with_optional_hint(
                suggest_closest(other, ["party", "npc", "char", "character", "leader"])
                    .map(|s| format!("did you mean `{s}`?")),
            ),
        )),
    }
}

pub(super) fn parse_dir(tok: &str, span: SourceSpan) -> ParseResult<DataDirection> {
    match tok {
        "up" => Ok(DataDirection::Up),
        "down" => Ok(DataDirection::Down),
        "left" => Ok(DataDirection::Left),
        "right" => Ok(DataDirection::Right),
        other => Err(Box::new(
            Diagnostic::error(
                "scene.invalid_direction",
                format!("expected direction (`up`/`down`/`left`/`right`), got `{other}`"),
            )
            .with_span(span)
            .with_optional_hint(
                suggest_closest(other, DIRECTIONS.iter().copied())
                    .map(|s| format!("did you mean `{s}`?")),
            ),
        )),
    }
}

pub(super) fn parse_axis(tok: &str, span: SourceSpan) -> ParseResult<DataAxis> {
    match tok {
        "x" => Ok(DataAxis::X),
        "y" => Ok(DataAxis::Y),
        other => Err(Box::new(
            Diagnostic::error(
                "scene.invalid_axis",
                format!("expected axis (`x`/`y`), got `{other}`"),
            )
            .with_span(span)
            .with_optional_hint(
                suggest_closest(other, AXES.iter().copied())
                    .map(|s| format!("did you mean `{s}`?")),
            ),
        )),
    }
}

pub(super) fn parse_dialogue_source(
    tok: &str,
    span: SourceSpan,
) -> ParseResult<DataDialogueSource> {
    if tok == "cannot_get_off" {
        return Ok(DataDialogueSource::CannotGetOff);
    }
    if let Some(id_str) = tok.strip_prefix("entry:") {
        return Ok(DataDialogueSource::Entry {
            id: parse_u16(id_str, span)?,
        });
    }
    if tok.starts_with("npc:") || tok.starts_with("npc(") {
        return Ok(DataDialogueSource::NpcDialogueId {
            actor: parse_actor(tok, span)?,
        });
    }
    Ok(DataDialogueSource::Entry {
        id: parse_u16(tok, span)?,
    })
}

pub(super) fn parse_dialogue_window(
    tok: &str,
    span: SourceSpan,
) -> ParseResult<DataDialogueWindow> {
    match tok {
        "standard" => Ok(DataDialogueWindow::Standard),
        "retained" => Ok(DataDialogueWindow::Retained),
        "cutscene" => Ok(DataDialogueWindow::Cutscene),
        "cutscene3" => Ok(DataDialogueWindow::Cutscene3),
        "ending_intro" => Ok(DataDialogueWindow::EndingIntro),
        "ending" => Ok(DataDialogueWindow::Ending),
        "cutscene5" => Ok(DataDialogueWindow::Cutscene5),
        "inline" => Ok(DataDialogueWindow::Inline),
        other => Err(Box::new(
            Diagnostic::error(
                "scene.invalid_window",
                format!("unknown dialogue window style `{other}`"),
            )
            .with_span(span)
            .with_optional_hint(
                suggest_closest(other, DIALOGUE_WINDOWS.iter().copied())
                    .map(|s| format!("did you mean `{s}`?")),
            ),
        )),
    }
}

pub(super) fn parse_mod_key(tok: &str, span: SourceSpan) -> ParseResult<String> {
    validate_mod_state_key(tok)
        .map(|()| tok.to_owned())
        .map_err(|msg| Box::new(Diagnostic::error("scene.invalid_mod_key", msg).with_span(span)))
}

pub(super) fn parse_mod_var_cmp(tok: &str, span: SourceSpan) -> ParseResult<DataModVarCmp> {
    match tok {
        "==" | "eq" | "equal" => Ok(DataModVarCmp::Equal),
        "!=" | "ne" | "not_equal" => Ok(DataModVarCmp::NotEqual),
        "<" | "lt" | "less" => Ok(DataModVarCmp::Less),
        "<=" | "le" | "less_or_equal" => Ok(DataModVarCmp::LessOrEqual),
        ">" | "gt" | "greater" => Ok(DataModVarCmp::Greater),
        ">=" | "ge" | "greater_or_equal" => Ok(DataModVarCmp::GreaterOrEqual),
        other => Err(Box::new(
            Diagnostic::error(
                "scene.invalid_operator",
                format!(
                    "unknown mod_var comparison `{other}` (expected `==`, `!=`, `<`, `<=`, `>`, `>=`)"
                ),
            )
            .with_span(span),
        )),
    }
}

pub(super) fn parse_i64(tok: &str, span: SourceSpan) -> ParseResult<i64> {
    let trimmed = tok.trim();
    let fail = || {
        Box::new(
            Diagnostic::error(
                "scene.invalid_integer",
                format!("invalid signed 64-bit integer `{tok}`"),
            )
            .with_span(span.clone()),
        )
    };
    let (neg, body) = match trimmed.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, trimmed),
    };
    if body.starts_with(['+', '-']) || body.is_empty() {
        return Err(fail());
    }
    if let Some(hex) = body.strip_prefix("0x").or_else(|| body.strip_prefix("0X")) {
        if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(fail());
        }
        let mag = u64::from_str_radix(hex, 16).map_err(|_| fail())?;
        if neg {
            const MIN_MAG: u64 = 1_u64 << 63;
            if mag > MIN_MAG {
                return Err(fail());
            }
            Ok(0_u64.wrapping_sub(mag) as i64)
        } else {
            i64::try_from(mag).map_err(|_| fail())
        }
    } else {
        if !body.bytes().all(|b| b.is_ascii_digit()) {
            return Err(fail());
        }
        trimmed.parse::<i64>().map_err(|_| fail())
    }
}
