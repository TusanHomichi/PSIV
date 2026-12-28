//! Shared pure-Rust WGSL slot interface validator for PSIV presentation
//! overlay shaders (`post.crt` and `battle.overlay`).
//!
//! Runs in both `psiv-data` / `psiv-pack` CLI (where `rust/deny.toml` excludes
//! `Apache-2.0`-only `codespan-reporting` pulled by `naga`) and `psiv-bevy`
//! (before Naga full type/layout validation) so both CLIs enforce the exact
//! same binding-group, fragment-input, and fragment-output slot contract.

use std::collections::BTreeMap;

/// Maximum permitted `@location(N)` input index supplied by Bevy's `Rectangle`
/// `Mesh2d` vertex output (`0`: world_position `vec4<f32>`, `1`: world_normal
/// `vec3<f32>`, `2`: uv `vec2<f32>`).
pub const MAX_MESH2D_FRAGMENT_INPUT_LOCATION: u32 = 2;

/// Allowed `@builtin(...)` fragment inputs on Bevy `Mesh2d` overlay shaders.
pub const ALLOWED_FRAGMENT_BUILTINS: &[&str] = &["position", "front_facing"];

/// Validates that comment-stripped WGSL `wgsl` conforms to PSIV's `Material2d`
/// overlay slot contract:
/// 1. Every `@group(G) @binding(B)` resource declaration MUST be
///    `@group(2) @binding(0)` with `var<uniform>`.
/// 2. `@fragment fn fs_main(...)` MUST declare `@location(0)` `vec4<f32>` output
///    (either directly on the return type or on a return struct member).
/// 3. Every `@fragment fn fs_main(...)` input parameter (and input struct
///    member) MUST use only `@builtin(position)`, `@builtin(front_facing)`, or
///    `@location(0..=4)`.
///
/// # Errors
///
/// Returns an actionable reason string describing the first contract violation.
pub fn validate_psiv_wgsl_interface(slot_id: &str, wgsl: &str) -> Result<(), String> {
    let stripped = strip_comments(wgsl)?;
    let tokens = tokenize(&stripped);
    let structs = parse_structs(&tokens);

    validate_resource_bindings(slot_id, &tokens)?;
    validate_fs_main_signature(slot_id, &tokens, &structs)?;
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tok<'a> {
    At,
    LParen,
    RParen,
    LBrace,
    RBrace,
    LAngle,
    RAngle,
    Colon,
    Comma,
    Semicolon,
    Arrow,
    Ident(&'a str),
    Number(&'a str),
    Other(char),
}

fn strip_comments(src: &str) -> Result<String, String> {
    let mut out = String::with_capacity(src.len());
    let mut chars = src.chars().peekable();
    let mut depth = 0usize;
    while let Some(ch) = chars.next() {
        if depth == 0 {
            if ch == '/' {
                match chars.peek() {
                    Some('/') => {
                        chars.next();
                        out.push(' ');
                        while let Some(&next) = chars.peek() {
                            if matches!(
                                next,
                                '\n' | '\r'
                                    | '\u{000B}'
                                    | '\u{000C}'
                                    | '\u{0085}'
                                    | '\u{2028}'
                                    | '\u{2029}'
                            ) {
                                break;
                            }
                            chars.next();
                        }
                        continue;
                    }
                    Some('*') => {
                        chars.next();
                        depth = 1;
                        out.push(' ');
                        continue;
                    }
                    _ => {}
                }
            }
            out.push(ch);
        } else if ch == '/' && chars.peek() == Some(&'*') {
            chars.next();
            depth += 1;
        } else if ch == '*' && chars.peek() == Some(&'/') {
            chars.next();
            depth -= 1;
            if depth == 0 {
                out.push(' ');
            }
        } else if ch == '\n' {
            out.push('\n');
        }
    }
    if depth != 0 {
        return Err("unclosed /* block comment".to_owned());
    }
    Ok(out)
}

fn tokenize(src: &str) -> Vec<Tok<'_>> {
    let mut out = Vec::new();
    let mut iter = src.char_indices().peekable();
    while let Some((idx, ch)) = iter.next() {
        if ch.is_whitespace() || matches!(ch, '\u{200E}' | '\u{200F}') {
            continue;
        }
        match ch {
            '@' => out.push(Tok::At),
            '(' => out.push(Tok::LParen),
            ')' => out.push(Tok::RParen),
            '{' => out.push(Tok::LBrace),
            '}' => out.push(Tok::RBrace),
            '<' => out.push(Tok::LAngle),
            '>' => out.push(Tok::RAngle),
            ':' => out.push(Tok::Colon),
            ',' => out.push(Tok::Comma),
            ';' => out.push(Tok::Semicolon),
            '-' if matches!(iter.peek(), Some(&(_, '>'))) => {
                iter.next();
                out.push(Tok::Arrow);
            }
            c if c.is_ascii_digit() => {
                let mut end = idx + c.len_utf8();
                while let Some(&(next_idx, next_ch)) = iter.peek() {
                    if next_ch.is_ascii_alphanumeric() || next_ch == '_' {
                        end = next_idx + next_ch.len_utf8();
                        iter.next();
                    } else {
                        break;
                    }
                }
                out.push(Tok::Number(&src[idx..end]));
            }
            c if c == '_' || c.is_alphabetic() => {
                let mut end = idx + c.len_utf8();
                while let Some(&(next_idx, next_ch)) = iter.peek() {
                    if next_ch == '_' || next_ch.is_alphanumeric() {
                        end = next_idx + next_ch.len_utf8();
                        iter.next();
                    } else {
                        break;
                    }
                }
                out.push(Tok::Ident(&src[idx..end]));
            }
            other => out.push(Tok::Other(other)),
        }
    }
    out
}

fn skip_balanced(tokens: &[Tok<'_>], start: usize, open: Tok<'_>, close: Tok<'_>) -> Option<usize> {
    if tokens.get(start) != Some(&open) {
        return None;
    }
    let mut depth = 0usize;
    let mut idx = start;
    while idx < tokens.len() {
        if tokens[idx] == open {
            depth += 1;
        } else if tokens[idx] == close {
            depth -= 1;
            if depth == 0 {
                return Some(idx + 1);
            }
        }
        idx += 1;
    }
    None
}

#[derive(Debug, Clone)]
struct Attr<'a> {
    name: &'a str,
    arg: Option<&'a str>,
    ident_args: Option<Vec<&'a str>>,
}

fn parse_attrs<'a>(tokens: &[Tok<'a>], mut cur: usize) -> (Vec<Attr<'a>>, usize) {
    let mut attrs = Vec::new();
    while tokens.get(cur) == Some(&Tok::At) {
        cur += 1;
        let Some(Tok::Ident(name)) = tokens.get(cur).copied() else {
            break;
        };
        cur += 1;
        let mut arg = None;
        let mut ident_args = None;
        if tokens.get(cur) == Some(&Tok::LParen) {
            if let Some(next) = skip_balanced(tokens, cur, Tok::LParen, Tok::RParen) {
                let inner = &tokens[cur + 1..next - 1];
                // Require an exact single-token argument (no compound
                // expressions like `@group(2 + 1)` or multi-argument lists).
                if inner.len() == 1 {
                    arg = match inner[0] {
                        Tok::Ident(s) | Tok::Number(s) => Some(s),
                        _ => None,
                    };
                }
                // Also capture comma-separated identifier lists for `@interpolate(...)`.
                if !inner.is_empty() {
                    let mut list = Vec::new();
                    let mut valid = true;
                    let mut idx = 0usize;
                    while idx < inner.len() {
                        if let Tok::Ident(ident) = inner[idx] {
                            list.push(ident);
                            idx += 1;
                            if idx < inner.len() {
                                if inner[idx] == Tok::Comma {
                                    idx += 1;
                                } else {
                                    valid = false;
                                    break;
                                }
                            }
                        } else {
                            valid = false;
                            break;
                        }
                    }
                    if valid && !list.is_empty() {
                        ident_args = Some(list);
                    }
                }
                cur = next;
            } else {
                break;
            }
        }
        attrs.push(Attr {
            name,
            arg,
            ident_args,
        });
    }
    (attrs, cur)
}

fn parse_u32_lit(raw: &str) -> Option<u32> {
    let trimmed = raw.trim_end_matches(['u', 'i']);
    if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        u32::from_str_radix(hex, 16).ok()
    } else {
        trimmed.parse::<u32>().ok()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WgslTy {
    Vec4F32,
    Vec3F32,
    Vec2F32,
    Bool,
    Other,
}

#[derive(Debug, Clone)]
struct StructMember<'a> {
    attrs: Vec<Attr<'a>>,
    ty: WgslTy,
}

fn parse_wgsl_type(tokens: &[Tok<'_>], start: usize) -> (WgslTy, usize) {
    let Some(Tok::Ident(ty)) = tokens.get(start).copied() else {
        return (WgslTy::Other, start);
    };
    let mut cur = start + 1;
    let mut kind = match ty {
        "vec4f" => WgslTy::Vec4F32,
        "vec3f" => WgslTy::Vec3F32,
        "vec2f" => WgslTy::Vec2F32,
        "bool" => WgslTy::Bool,
        _ => WgslTy::Other,
    };
    if tokens.get(cur) == Some(&Tok::LAngle)
        && let Some(after) = skip_balanced(tokens, cur, Tok::LAngle, Tok::RAngle)
    {
        if after == cur + 3 && tokens.get(cur + 1) == Some(&Tok::Ident("f32")) {
            kind = match ty {
                "vec4" => WgslTy::Vec4F32,
                "vec3" => WgslTy::Vec3F32,
                "vec2" => WgslTy::Vec2F32,
                _ => WgslTy::Other,
            };
        }
        cur = after;
    }
    (kind, cur)
}

fn parse_structs<'a>(tokens: &[Tok<'a>]) -> BTreeMap<&'a str, Vec<StructMember<'a>>> {
    let mut structs = BTreeMap::new();
    let mut i = 0usize;
    let mut brace_depth = 0usize;
    while i < tokens.len() {
        match tokens[i] {
            Tok::LBrace => {
                brace_depth += 1;
                i += 1;
            }
            Tok::RBrace => {
                brace_depth = brace_depth.saturating_sub(1);
                i += 1;
            }
            Tok::Ident("struct") if brace_depth == 0 => {
                if let Some(Tok::Ident(name)) = tokens.get(i + 1).copied()
                    && tokens.get(i + 2) == Some(&Tok::LBrace)
                    && let Some(end) = skip_balanced(tokens, i + 2, Tok::LBrace, Tok::RBrace)
                {
                    let mut members = Vec::new();
                    let mut m = i + 3;
                    let body_end = end - 1;
                    while m < body_end {
                        let (attrs, after_attrs) = parse_attrs(tokens, m);
                        m = after_attrs;
                        if !matches!(tokens.get(m), Some(Tok::Ident(_))) {
                            m += 1;
                            continue;
                        }
                        m += 1;
                        if tokens.get(m) != Some(&Tok::Colon) {
                            continue;
                        }
                        m += 1;
                        let (ty, after_ty) = parse_wgsl_type(tokens, m);
                        m = after_ty;
                        if tokens.get(m) == Some(&Tok::Comma) {
                            m += 1;
                        }
                        members.push(StructMember { attrs, ty });
                    }
                    structs.insert(name, members);
                    i = end;
                    continue;
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    structs
}

fn validate_resource_bindings(slot_id: &str, tokens: &[Tok<'_>]) -> Result<(), String> {
    let mut i = 0usize;
    let mut brace_depth = 0usize;
    while i < tokens.len() {
        match tokens[i] {
            Tok::LBrace => {
                brace_depth += 1;
                i += 1;
                continue;
            }
            Tok::RBrace => {
                brace_depth = brace_depth.saturating_sub(1);
                i += 1;
                continue;
            }
            Tok::At if brace_depth == 0 => {}
            _ => {
                i += 1;
                continue;
            }
        }

        let (attrs, cur) = parse_attrs(tokens, i);
        let group_attr = attrs.iter().find(|a| a.name == "group");
        let binding_attr = attrs.iter().find(|a| a.name == "binding");

        if group_attr.is_some() || binding_attr.is_some() {
            let group = group_attr.and_then(|a| a.arg);
            let binding = binding_attr.and_then(|a| a.arg);
            let group_num = group.and_then(parse_u32_lit);
            let binding_num = binding.and_then(parse_u32_lit);
            if group_num != Some(2) || binding_num != Some(0) {
                return Err(format!(
                    "slot `{slot_id}` declares unsupported resource binding `@group({}) @binding({})` (only `@group(2) @binding(0) var<uniform>` with single integer literals is permitted)",
                    group.unwrap_or("<invalid>"),
                    binding.unwrap_or("<invalid>")
                ));
            }
            let is_var_uniform = tokens.get(cur) == Some(&Tok::Ident("var"))
                && tokens.get(cur + 1) == Some(&Tok::LAngle)
                && tokens.get(cur + 2) == Some(&Tok::Ident("uniform"))
                && tokens.get(cur + 3) == Some(&Tok::RAngle);
            if !is_var_uniform {
                return Err(format!(
                    "slot `{slot_id}` `@group(2) @binding(0)` must be declared as `var<uniform>`"
                ));
            }
        }
        i = cur.max(i + 1);
    }
    Ok(())
}

fn validate_input_attrs_and_type(
    slot_id: &str,
    attrs: &[Attr<'_>],
    ty: WgslTy,
) -> Result<(), String> {
    for attr in attrs {
        match attr.name {
            "builtin" => {
                let builtin = attr.arg.unwrap_or("");
                if !ALLOWED_FRAGMENT_BUILTINS.contains(&builtin) {
                    return Err(format!(
                        "slot `{slot_id}` fragment input uses unsupported `@builtin({builtin})`"
                    ));
                }
                match builtin {
                    "position" if ty != WgslTy::Vec4F32 => {
                        return Err(format!(
                            "slot `{slot_id}` fragment input `@builtin(position)` must have type `vec4<f32>`"
                        ));
                    }
                    "front_facing" if ty != WgslTy::Bool => {
                        return Err(format!(
                            "slot `{slot_id}` fragment input `@builtin(front_facing)` must have type `bool`"
                        ));
                    }
                    _ => {}
                }
            }
            "location" => {
                let Some(loc) = attr.arg.and_then(parse_u32_lit) else {
                    return Err(format!(
                        "slot `{slot_id}` fragment input has invalid `@location(...)`"
                    ));
                };
                match loc {
                    0 if ty != WgslTy::Vec4F32 => {
                        return Err(format!(
                            "slot `{slot_id}` fragment input `@location(0)` (world_position) must have type `vec4<f32>`"
                        ));
                    }
                    1 if ty != WgslTy::Vec3F32 => {
                        return Err(format!(
                            "slot `{slot_id}` fragment input `@location(1)` (world_normal) must have type `vec3<f32>`"
                        ));
                    }
                    2 if ty != WgslTy::Vec2F32 => {
                        return Err(format!(
                            "slot `{slot_id}` fragment input `@location(2)` (uv) must have type `vec2<f32>`"
                        ));
                    }
                    0..=MAX_MESH2D_FRAGMENT_INPUT_LOCATION => {}
                    _ => {
                        return Err(format!(
                            "slot `{slot_id}` fragment input `@location({loc})` exceeds Rectangle Mesh2d vertex outputs (0..={MAX_MESH2D_FRAGMENT_INPUT_LOCATION})"
                        ));
                    }
                }
            }
            "interpolate" => {
                let allowed = matches!(
                    attr.ident_args.as_deref(),
                    Some(["perspective"]) | Some(["perspective", "center"])
                );
                if !allowed {
                    return Err(format!(
                        "slot `{slot_id}` fragment input `@interpolate(...)` must use perspective/center interpolation"
                    ));
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn validate_fs_main_signature(
    slot_id: &str,
    tokens: &[Tok<'_>],
    structs: &BTreeMap<&str, Vec<StructMember<'_>>>,
) -> Result<(), String> {
    let mut i = 0usize;
    let mut brace_depth = 0usize;
    let mut fragment_count = 0usize;
    let mut saw_valid_fs_main = false;
    while i < tokens.len() {
        match tokens[i] {
            Tok::LBrace => {
                brace_depth += 1;
                i += 1;
                continue;
            }
            Tok::RBrace => {
                brace_depth = brace_depth.saturating_sub(1);
                i += 1;
                continue;
            }
            Tok::At if brace_depth == 0 => {}
            _ => {
                i += 1;
                continue;
            }
        }

        let (attrs, cur) = parse_attrs(tokens, i);
        let is_fragment = attrs.iter().any(|a| a.name == "fragment");
        if is_fragment && tokens.get(cur) == Some(&Tok::Ident("fn")) {
            fragment_count += 1;
            if fragment_count > 1 {
                return Err(format!(
                    "slot `{slot_id}` must declare exactly one `@fragment` entry point (`fs_main`)"
                ));
            }
            let fn_name = match tokens.get(cur + 1).copied() {
                Some(Tok::Ident(name)) => name,
                _ => {
                    return Err(format!("slot `{slot_id}` requires `@fragment fn fs_main`"));
                }
            };
            if fn_name != "fs_main" {
                return Err(format!(
                    "slot `{slot_id}` requires `@fragment fn fs_main` (found `{fn_name}`)"
                ));
            }
            if tokens.get(cur + 2) != Some(&Tok::LParen) {
                return Err(format!("slot `{slot_id}` requires `@fragment fn fs_main`"));
            }
            let Some(after_params) = skip_balanced(tokens, cur + 2, Tok::LParen, Tok::RParen)
            else {
                return Err(format!("slot `{slot_id}` requires `@fragment fn fs_main`"));
            };
            // Validate every fragment input parameter (and input struct members).
            let mut p = cur + 3;
            let params_end = after_params - 1;
            while p < params_end {
                let (p_attrs, after_p_attrs) = parse_attrs(tokens, p);
                p = after_p_attrs;
                if !matches!(tokens.get(p), Some(Tok::Ident(_))) {
                    p += 1;
                    continue;
                }
                p += 1;
                if tokens.get(p) == Some(&Tok::Colon) {
                    p += 1;
                    if let Some(Tok::Ident(ty_name)) = tokens.get(p).copied()
                        && let Some(members) = structs.get(ty_name)
                    {
                        for member in members {
                            validate_input_attrs_and_type(slot_id, &member.attrs, member.ty)?;
                        }
                        p += 1;
                    } else {
                        let (ty, after_ty) = parse_wgsl_type(tokens, p);
                        validate_input_attrs_and_type(slot_id, &p_attrs, ty)?;
                        p = after_ty;
                    }
                } else {
                    validate_input_attrs_and_type(slot_id, &p_attrs, WgslTy::Other)?;
                }
                if tokens.get(p) == Some(&Tok::Comma) {
                    p += 1;
                }
            }

            // Require `-> @location(0) vec4<f32>` (directly or via return struct).
            if tokens.get(after_params) != Some(&Tok::Arrow) {
                return Err(format!(
                    "slot `{slot_id}` `fs_main` must return `@location(0) vec4<f32>`"
                ));
            }
            let (ret_attrs, ret_ty_pos) = parse_attrs(tokens, after_params + 1);
            let direct_loc0 = ret_attrs
                .iter()
                .any(|a| a.name == "location" && a.arg.and_then(parse_u32_lit) == Some(0));
            let (direct_ty, _) = parse_wgsl_type(tokens, ret_ty_pos);
            let direct_ok = direct_loc0 && direct_ty == WgslTy::Vec4F32;
            let struct_ok = matches!(
                tokens.get(ret_ty_pos).copied(),
                Some(Tok::Ident(ret_struct))
                if structs.get(ret_struct).is_some_and(|members| {
                    members.iter().any(|m| {
                        m.ty == WgslTy::Vec4F32
                            && m.attrs.iter().any(|a| {
                                a.name == "location" && a.arg.and_then(parse_u32_lit) == Some(0)
                            })
                    })
                })
            );
            if !direct_ok && !struct_ok {
                return Err(format!(
                    "slot `{slot_id}` `fs_main` must output `@location(0) vec4<f32>`"
                ));
            }
            saw_valid_fs_main = true;
        }
        i = cur.max(i + 1);
    }
    if saw_valid_fs_main {
        Ok(())
    } else {
        Err(format!("slot `{slot_id}` requires `@fragment fn fs_main`"))
    }
}
