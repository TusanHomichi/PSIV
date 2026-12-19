//! Minimal zero-dependency regex matcher for `route_abilities` map patterns.
//!
//! Supports `^`, `$`, `.`, literal characters, `\x` escapes, character classes
//! `[...]`, alternation `|`, grouping `(...)`, and quantifiers `*`, `+`, `?`.

/// Match `pattern` anywhere inside `text` (equivalent to Python `re.search`).
#[must_use]
pub fn search(pattern: &str, text: &str) -> bool {
    let chars: Vec<char> = text.chars().collect();
    let Some(expr) = parse_regex(pattern) else {
        return false;
    };
    for start in 0..=chars.len() {
        if !match_node(&expr, &chars, start).is_empty() {
            return true;
        }
    }
    false
}

#[derive(Clone, Debug)]
enum Node {
    Seq(Vec<Node>),
    Alt(Vec<Node>),
    Start,
    End,
    Any,
    Lit(char),
    Class {
        negated: bool,
        items: Vec<(char, char)>,
    },
    Repeat {
        inner: Box<Node>,
        min: usize,
        max: Option<usize>,
    },
}

fn parse_regex(input: &str) -> Option<Node> {
    let chars: Vec<char> = input.chars().collect();
    let mut pos = 0;
    let node = parse_alt(&chars, &mut pos)?;
    (pos == chars.len()).then_some(node)
}

fn parse_alt(chars: &[char], pos: &mut usize) -> Option<Node> {
    let mut branches = vec![parse_seq(chars, pos)?];
    while chars.get(*pos) == Some(&'|') {
        *pos += 1;
        branches.push(parse_seq(chars, pos)?);
    }
    Some(if branches.len() == 1 {
        branches.pop().unwrap()
    } else {
        Node::Alt(branches)
    })
}

fn parse_seq(chars: &[char], pos: &mut usize) -> Option<Node> {
    let mut items = Vec::new();
    while let Some(&ch) = chars.get(*pos) {
        if ch == ')' || ch == '|' {
            break;
        }
        items.push(parse_quantified(chars, pos)?);
    }
    Some(Node::Seq(items))
}

fn parse_quantified(chars: &[char], pos: &mut usize) -> Option<Node> {
    let atom = parse_atom(chars, pos)?;
    let (min, max) = match chars.get(*pos) {
        Some('*') => {
            *pos += 1;
            (0, None)
        }
        Some('+') => {
            *pos += 1;
            (1, None)
        }
        Some('?') => {
            *pos += 1;
            (0, Some(1))
        }
        _ => return Some(atom),
    };
    Some(Node::Repeat {
        inner: Box::new(atom),
        min,
        max,
    })
}

fn parse_atom(chars: &[char], pos: &mut usize) -> Option<Node> {
    let &ch = chars.get(*pos)?;
    *pos += 1;
    match ch {
        '^' => Some(Node::Start),
        '$' => Some(Node::End),
        '.' => Some(Node::Any),
        '\\' => chars.get(*pos).map(|&escaped| {
            *pos += 1;
            Node::Lit(escaped)
        }),
        '(' => {
            let inner = parse_alt(chars, pos)?;
            if chars.get(*pos) != Some(&')') {
                return None;
            }
            *pos += 1;
            Some(inner)
        }
        '[' => {
            let negated = if chars.get(*pos) == Some(&'^') {
                *pos += 1;
                true
            } else {
                false
            };
            let mut items = Vec::new();
            while let Some(&c) = chars.get(*pos) {
                if c == ']' && !items.is_empty() {
                    *pos += 1;
                    return Some(Node::Class { negated, items });
                }
                *pos += 1;
                let lo = if c == '\\' {
                    let &e = chars.get(*pos)?;
                    *pos += 1;
                    e
                } else {
                    c
                };
                if chars.get(*pos) == Some(&'-')
                    && let Some(&next) = chars.get(*pos + 1)
                    && next != ']'
                {
                    *pos += 2;
                    let hi = if next == '\\' {
                        let &e = chars.get(*pos)?;
                        *pos += 1;
                        e
                    } else {
                        next
                    };
                    items.push((lo, hi));
                } else {
                    items.push((lo, lo));
                }
            }
            None
        }
        other => Some(Node::Lit(other)),
    }
}

fn match_node(node: &Node, text: &[char], pos: usize) -> Vec<usize> {
    match node {
        Node::Start => {
            if pos == 0 {
                vec![pos]
            } else {
                Vec::new()
            }
        }
        Node::End => {
            if pos == text.len() {
                vec![pos]
            } else {
                Vec::new()
            }
        }
        Node::Any => {
            if text.get(pos).is_some_and(|&c| c != '\n') {
                vec![pos + 1]
            } else {
                Vec::new()
            }
        }
        Node::Lit(expected) => {
            if text.get(pos) == Some(expected) {
                vec![pos + 1]
            } else {
                Vec::new()
            }
        }
        Node::Class { negated, items } => {
            let Some(&ch) = text.get(pos) else {
                return Vec::new();
            };
            let hit = items.iter().any(|&(lo, hi)| lo <= ch && ch <= hi);
            if hit != *negated {
                vec![pos + 1]
            } else {
                Vec::new()
            }
        }
        Node::Seq(items) => {
            let mut positions = vec![pos];
            for item in items {
                let mut next = Vec::new();
                for p in positions {
                    for end in match_node(item, text, p) {
                        if !next.contains(&end) {
                            next.push(end);
                        }
                    }
                }
                if next.is_empty() {
                    return Vec::new();
                }
                positions = next;
            }
            positions
        }
        Node::Alt(branches) => {
            let mut out = Vec::new();
            for branch in branches {
                for end in match_node(branch, text, pos) {
                    if !out.contains(&end) {
                        out.push(end);
                    }
                }
            }
            out
        }
        Node::Repeat { inner, min, max } => {
            let mut current = vec![pos];
            let mut results = Vec::new();
            let mut count = 0usize;
            loop {
                if count >= *min {
                    for &p in &current {
                        if !results.contains(&p) {
                            results.push(p);
                        }
                    }
                }
                if max.is_some_and(|limit| count >= limit) {
                    break;
                }
                let mut next = Vec::new();
                for &p in &current {
                    for end in match_node(inner, text, p) {
                        if end != p && !next.contains(&end) {
                            next.push(end);
                        }
                    }
                }
                if next.is_empty() {
                    break;
                }
                current = next;
                count += 1;
            }
            results
        }
    }
}
