//! Lexical and operand parsing helpers for [`super`].

use crate::data_scene::{
    DataActorRef, DataAxis, DataDialogueSource, DataDialogueWindow, DataDirection, DataFlag,
    DataFlagBank,
};

use super::SceneScriptError;

pub(super) enum CondHeader {
    Flag { flag: DataFlag, inverted: bool },
    Party { who: u8, inverted: bool },
}

pub(super) fn parse_cond_header(
    text: &str,
    line_no: usize,
) -> Result<CondHeader, SceneScriptError> {
    let (inverted, rest) = if let Some(after) = text.strip_prefix("not ") {
        (true, after.trim())
    } else if let Some(after) = text.strip_prefix("not\t") {
        (true, after.trim())
    } else {
        (false, text.trim())
    };

    if let Some(inner) = strip_call(rest, "flag") {
        return Ok(CondHeader::Flag {
            flag: parse_flag(inner, line_no)?,
            inverted,
        });
    }
    if let Some(inner) = strip_call(rest, "party") {
        return Ok(CondHeader::Party {
            who: parse_u8(inner.trim(), line_no)?,
            inverted,
        });
    }
    Err(SceneScriptError::new(
        line_no,
        format!("unsupported condition `{rest}`; expected `flag(<bank>:<id>)` or `party(<id>)`"),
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

pub(super) fn tokenize(line: &str, line_no: usize) -> Result<Vec<String>, SceneScriptError> {
    let mut tokens = Vec::new();
    let mut chars = line.chars().peekable();
    while let Some(&ch) = chars.peek() {
        if ch.is_whitespace() || ch == ',' {
            chars.next();
            continue;
        }
        if ch == '"' {
            chars.next();
            let mut buf = String::new();
            let mut closed = false;
            while let Some(c) = chars.next() {
                if c == '\\' {
                    let next = chars.next().ok_or_else(|| {
                        SceneScriptError::new(line_no, "unterminated escape in string literal")
                    })?;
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
                return Err(SceneScriptError::new(
                    line_no,
                    "unterminated string literal",
                ));
            }
            tokens.push(buf);
        } else {
            let mut buf = String::new();
            while let Some(&c) = chars.peek() {
                if c.is_whitespace() || c == ',' {
                    break;
                }
                buf.push(c);
                chars.next();
            }
            tokens.push(buf);
        }
    }
    Ok(tokens)
}

pub(super) fn validate_label_name(label: &str, line_no: usize) -> Result<(), SceneScriptError> {
    if label.is_empty()
        || !label
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(SceneScriptError::new(
            line_no,
            format!("invalid label name `{label}` (use ASCII letters, digits, `_`, `-`)"),
        ));
    }
    Ok(())
}

pub(super) fn parse_label_ref(tok: &str, line_no: usize) -> Result<String, SceneScriptError> {
    let label = tok.strip_prefix('@').ok_or_else(|| {
        SceneScriptError::new(
            line_no,
            format!("expected label reference `@name`, got `{tok}`"),
        )
    })?;
    validate_label_name(label, line_no)?;
    Ok(label.to_owned())
}

pub(super) fn expect_argc(
    head: &str,
    args: &[String],
    expected: usize,
    line_no: usize,
) -> Result<(), SceneScriptError> {
    if args.len() != expected {
        return Err(SceneScriptError::new(
            line_no,
            format!(
                "`{head}` expects {expected} argument(s), found {}",
                args.len()
            ),
        ));
    }
    Ok(())
}

pub(super) fn expect_argc_range(
    head: &str,
    args: &[String],
    min: usize,
    max: usize,
    line_no: usize,
) -> Result<(), SceneScriptError> {
    if !(min..=max).contains(&args.len()) {
        return Err(SceneScriptError::new(
            line_no,
            format!(
                "`{head}` expects {min}..={max} argument(s), found {}",
                args.len()
            ),
        ));
    }
    Ok(())
}

fn parse_u64_radix(tok: &str, line_no: usize) -> Result<u64, SceneScriptError> {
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
    .map_err(|_| SceneScriptError::new(line_no, format!("invalid unsigned integer `{tok}`")))
}

pub(super) fn parse_u8(tok: &str, line_no: usize) -> Result<u8, SceneScriptError> {
    u8::try_from(parse_u64_radix(tok, line_no)?)
        .map_err(|_| SceneScriptError::new(line_no, format!("value `{tok}` out of u8 range")))
}

pub(super) fn parse_u16(tok: &str, line_no: usize) -> Result<u16, SceneScriptError> {
    u16::try_from(parse_u64_radix(tok, line_no)?)
        .map_err(|_| SceneScriptError::new(line_no, format!("value `{tok}` out of u16 range")))
}

pub(super) fn parse_u32(tok: &str, line_no: usize) -> Result<u32, SceneScriptError> {
    u32::try_from(parse_u64_radix(tok, line_no)?)
        .map_err(|_| SceneScriptError::new(line_no, format!("value `{tok}` out of u32 range")))
}

pub(super) fn parse_usize(tok: &str, line_no: usize) -> Result<usize, SceneScriptError> {
    usize::try_from(parse_u64_radix(tok, line_no)?)
        .map_err(|_| SceneScriptError::new(line_no, format!("value `{tok}` out of usize range")))
}

pub(super) fn parse_i32(tok: &str, line_no: usize) -> Result<i32, SceneScriptError> {
    let trimmed = tok.trim();
    if let Some(neg) = trimmed.strip_prefix('-') {
        let abs = parse_u64_radix(neg, line_no)?;
        let val = -i64::try_from(abs).map_err(|_| {
            SceneScriptError::new(line_no, format!("value `{tok}` out of i32 range"))
        })?;
        i32::try_from(val)
            .map_err(|_| SceneScriptError::new(line_no, format!("value `{tok}` out of i32 range")))
    } else {
        let pos = parse_u64_radix(trimmed, line_no)?;
        i32::try_from(pos)
            .map_err(|_| SceneScriptError::new(line_no, format!("value `{tok}` out of i32 range")))
    }
}

pub(super) fn parse_bool(tok: &str, line_no: usize) -> Result<bool, SceneScriptError> {
    match tok {
        "true" | "1" | "on" | "yes" => Ok(true),
        "false" | "0" | "off" | "no" => Ok(false),
        other => Err(SceneScriptError::new(
            line_no,
            format!("expected boolean (`true`/`false`), got `{other}`"),
        )),
    }
}

pub(super) fn parse_wait_opt(tok: Option<&str>, line_no: usize) -> Result<bool, SceneScriptError> {
    match tok {
        None | Some("wait") | Some("true") => Ok(true),
        Some("nowait") | Some("false") => Ok(false),
        Some(other) => Err(SceneScriptError::new(
            line_no,
            format!("expected `wait` or `nowait`, got `{other}`"),
        )),
    }
}

pub(super) fn parse_flag(tok: &str, line_no: usize) -> Result<DataFlag, SceneScriptError> {
    let (bank_str, id_str) = tok
        .split_once(':')
        .or_else(|| tok.split_once(','))
        .ok_or_else(|| {
            SceneScriptError::new(
                line_no,
                format!("expected flag `<bank>:<id>` (e.g. `event:0x10`), got `{tok}`"),
            )
        })?;
    let bank = match bank_str.trim() {
        "event" => DataFlagBank::Event,
        "temp" => DataFlagBank::Temp,
        "town" => DataFlagBank::Town,
        other => {
            return Err(SceneScriptError::new(
                line_no,
                format!("unknown flag bank `{other}` (use `event`, `temp`, or `town`)"),
            ));
        }
    };
    let id = parse_u16(id_str.trim(), line_no)?;
    Ok(DataFlag { bank, id })
}

pub(super) fn parse_actor(tok: &str, line_no: usize) -> Result<DataActorRef, SceneScriptError> {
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
        return Err(SceneScriptError::new(
            line_no,
            format!(
                "expected actor (`leader`, `party:<slot>`, `npc:<idx>`, `char:<id>`), got `{tok}`"
            ),
        ));
    };

    match inner.0 {
        "party" => Ok(DataActorRef::PartyMember {
            slot: parse_usize(inner.1, line_no)?,
        }),
        "npc" => Ok(DataActorRef::Npc {
            index: parse_usize(inner.1, line_no)?,
        }),
        "char" | "character" => Ok(DataActorRef::Character {
            id: parse_u8(inner.1, line_no)?,
        }),
        other => Err(SceneScriptError::new(
            line_no,
            format!("unknown actor kind `{other}`"),
        )),
    }
}

pub(super) fn parse_dir(tok: &str, line_no: usize) -> Result<DataDirection, SceneScriptError> {
    match tok {
        "up" => Ok(DataDirection::Up),
        "down" => Ok(DataDirection::Down),
        "left" => Ok(DataDirection::Left),
        "right" => Ok(DataDirection::Right),
        other => Err(SceneScriptError::new(
            line_no,
            format!("expected direction (`up`/`down`/`left`/`right`), got `{other}`"),
        )),
    }
}

pub(super) fn parse_axis(tok: &str, line_no: usize) -> Result<DataAxis, SceneScriptError> {
    match tok {
        "x" => Ok(DataAxis::X),
        "y" => Ok(DataAxis::Y),
        other => Err(SceneScriptError::new(
            line_no,
            format!("expected axis (`x`/`y`), got `{other}`"),
        )),
    }
}

pub(super) fn parse_dialogue_source(
    tok: &str,
    line_no: usize,
) -> Result<DataDialogueSource, SceneScriptError> {
    if tok == "cannot_get_off" {
        return Ok(DataDialogueSource::CannotGetOff);
    }
    if let Some(id_str) = tok.strip_prefix("entry:") {
        return Ok(DataDialogueSource::Entry {
            id: parse_u16(id_str, line_no)?,
        });
    }
    if tok.starts_with("npc:") || tok.starts_with("npc(") {
        return Ok(DataDialogueSource::NpcDialogueId {
            actor: parse_actor(tok, line_no)?,
        });
    }
    Ok(DataDialogueSource::Entry {
        id: parse_u16(tok, line_no)?,
    })
}

pub(super) fn parse_dialogue_window(
    tok: &str,
    line_no: usize,
) -> Result<DataDialogueWindow, SceneScriptError> {
    match tok {
        "standard" => Ok(DataDialogueWindow::Standard),
        "retained" => Ok(DataDialogueWindow::Retained),
        "cutscene" => Ok(DataDialogueWindow::Cutscene),
        "cutscene3" => Ok(DataDialogueWindow::Cutscene3),
        "ending_intro" => Ok(DataDialogueWindow::EndingIntro),
        "ending" => Ok(DataDialogueWindow::Ending),
        "cutscene5" => Ok(DataDialogueWindow::Cutscene5),
        "inline" => Ok(DataDialogueWindow::Inline),
        other => Err(SceneScriptError::new(
            line_no,
            format!("unknown dialogue window style `{other}`"),
        )),
    }
}
