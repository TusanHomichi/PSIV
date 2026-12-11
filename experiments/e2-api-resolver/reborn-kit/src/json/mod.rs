//! Spanned JSON: every node remembers the file and byte span it came from.
//!
//! The kit parses each pack file exactly once into a [`Node`] tree. Merging
//! patches keeps the per-node [`Origin`], so a decode error deep inside a
//! merged record still points at the exact token the responsible pack wrote.
//! Locations are structural ([`JsonPointer`] plus parser spans); nothing in
//! the kit searches file text for a key.

mod de;
mod parse;
mod pointer;

pub use de::{DecodeError, DecodeErrorKind, DecodeMode, decode, decode_lenient};
pub use parse::{MAX_DEPTH, SyntaxError, SyntaxErrorKind, parse};
pub use pointer::JsonPointer;

use serde_json::{Map, Number, Value};

/// Index of a parsed file inside a [`crate::SourceMap`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FileId(pub(crate) u32);

impl FileId {
    /// Origin for values the kit or a codec synthesizes without a file.
    pub const SYNTHETIC: Self = Self(u32::MAX);

    /// Whether this id names a real parsed file.
    #[must_use]
    pub fn is_synthetic(self) -> bool {
        self == Self::SYNTHETIC
    }
}

/// Half-open byte range `start..end` inside one file's text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Span {
    /// First byte of the token.
    pub start: usize,
    /// One past the last byte of the token.
    pub end: usize,
}

impl Span {
    /// The span `start..end`.
    #[must_use]
    pub const fn new(start: usize, end: usize) -> Self {
        Self { start, end }
    }
}

/// Where a node came from: the file and the token's byte span.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Origin {
    /// File holding the token.
    pub file: FileId,
    /// Byte span of the token.
    pub span: Span,
}

impl Origin {
    /// An origin with no file (values synthesized by the kit or a codec).
    pub const SYNTHETIC: Self = Self {
        file: FileId::SYNTHETIC,
        span: Span { start: 0, end: 0 },
    };
}

/// One object member, with the origin of its key token.
#[derive(Debug, Clone, PartialEq)]
pub struct Member {
    /// Member name.
    pub key: String,
    /// Origin of the quoted key token.
    pub key_origin: Origin,
    /// Member value.
    pub value: Node,
}

/// JSON value kinds.
#[derive(Debug, Clone, PartialEq)]
pub enum NodeKind {
    /// `null`
    Null,
    /// `true` / `false`
    Bool(bool),
    /// Integer tokens stay exact (`u64`/`i64`); only fractional or exponent
    /// tokens become `f64`.
    Number(Number),
    /// String with escapes decoded.
    String(String),
    /// Array elements in order.
    Array(Vec<Node>),
    /// Object members in source order; duplicate keys are a syntax error.
    Object(Vec<Member>),
}

/// A JSON value plus the origin of the token that produced it.
#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    /// File and span of the value token.
    pub origin: Origin,
    /// The value.
    pub kind: NodeKind,
}

impl Node {
    /// Builds a node.
    #[must_use]
    pub const fn new(origin: Origin, kind: NodeKind) -> Self {
        Self { origin, kind }
    }

    /// The members of an object node.
    #[must_use]
    pub fn as_object(&self) -> Option<&[Member]> {
        match &self.kind {
            NodeKind::Object(members) => Some(members),
            _ => None,
        }
    }

    /// The elements of an array node.
    #[must_use]
    pub fn as_array(&self) -> Option<&[Node]> {
        match &self.kind {
            NodeKind::Array(items) => Some(items),
            _ => None,
        }
    }

    /// The text of a string node.
    #[must_use]
    pub fn as_str(&self) -> Option<&str> {
        match &self.kind {
            NodeKind::String(text) => Some(text),
            _ => None,
        }
    }

    /// The member named `key` of an object node.
    #[must_use]
    pub fn member(&self, key: &str) -> Option<&Member> {
        self.as_object()?.iter().find(|m| m.key == key)
    }

    /// The value of member `key` of an object node.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&Node> {
        self.member(key).map(|m| &m.value)
    }

    /// Follows `pointer` from this node (object keys and array indices).
    #[must_use]
    pub fn pointer(&self, pointer: &JsonPointer) -> Option<&Node> {
        let mut current = self;
        for token in pointer.tokens() {
            current = match &current.kind {
                NodeKind::Object(members) => &members.iter().find(|m| m.key == *token)?.value,
                NodeKind::Array(items) => items.get(token.parse::<usize>().ok()?)?,
                _ => return None,
            };
        }
        Some(current)
    }

    /// Short name of the value kind, for diagnostics.
    #[must_use]
    pub fn kind_name(&self) -> &'static str {
        match self.kind {
            NodeKind::Null => "null",
            NodeKind::Bool(_) => "boolean",
            NodeKind::Number(_) => "number",
            NodeKind::String(_) => "string",
            NodeKind::Array(_) => "array",
            NodeKind::Object(_) => "object",
        }
    }

    /// Converts to a plain [`serde_json::Value`] (origins dropped).
    #[must_use]
    pub fn to_value(&self) -> Value {
        match &self.kind {
            NodeKind::Null => Value::Null,
            NodeKind::Bool(b) => Value::Bool(*b),
            NodeKind::Number(n) => Value::Number(n.clone()),
            NodeKind::String(s) => Value::String(s.clone()),
            NodeKind::Array(items) => Value::Array(items.iter().map(Self::to_value).collect()),
            NodeKind::Object(members) => Value::Object(
                members
                    .iter()
                    .map(|m| (m.key.clone(), m.value.to_value()))
                    .collect::<Map<_, _>>(),
            ),
        }
    }

    /// Builds a node tree from `value`, stamping every node with `origin`.
    #[must_use]
    pub fn from_value(value: &Value, origin: Origin) -> Self {
        let kind = match value {
            Value::Null => NodeKind::Null,
            Value::Bool(b) => NodeKind::Bool(*b),
            Value::Number(n) => NodeKind::Number(n.clone()),
            Value::String(s) => NodeKind::String(s.clone()),
            Value::Array(items) => {
                NodeKind::Array(items.iter().map(|v| Self::from_value(v, origin)).collect())
            }
            Value::Object(map) => NodeKind::Object(
                map.iter()
                    .map(|(k, v)| Member {
                        key: k.clone(),
                        key_origin: origin,
                        value: Self::from_value(v, origin),
                    })
                    .collect(),
            ),
        };
        Self { origin, kind }
    }

    /// Rebuilds `value` as a node tree that reuses `self`'s nodes (and their
    /// origins) wherever the value is unchanged, stamping only changed parts
    /// with `changed`. Keeps attribution exact after a codec rewrite.
    #[must_use]
    pub fn rebase(&self, value: &Value, changed: Origin) -> Self {
        if self.to_value() == *value {
            return self.clone();
        }
        match (&self.kind, value) {
            (NodeKind::Object(old), Value::Object(new)) => {
                let members = new
                    .iter()
                    .map(|(key, v)| match old.iter().find(|m| &m.key == key) {
                        Some(m) => Member {
                            key: key.clone(),
                            key_origin: m.key_origin,
                            value: m.value.rebase(v, changed),
                        },
                        None => Member {
                            key: key.clone(),
                            key_origin: changed,
                            value: Self::from_value(v, changed),
                        },
                    })
                    .collect();
                Self::new(changed, NodeKind::Object(members))
            }
            (NodeKind::Array(old), Value::Array(new)) if old.len() == new.len() => Self::new(
                changed,
                NodeKind::Array(
                    old.iter()
                        .zip(new)
                        .map(|(o, v)| o.rebase(v, changed))
                        .collect(),
                ),
            ),
            _ => Self::from_value(value, changed),
        }
    }
}

/// 1-based line and column (in characters) of byte `offset` in `text`.
#[must_use]
pub fn line_col(text: &str, offset: usize) -> (usize, usize) {
    let offset = offset.min(text.len());
    let before = &text[..text.floor_char_boundary(offset)];
    let line = before.matches('\n').count() + 1;
    let line_start = before.rfind('\n').map_or(0, |i| i + 1);
    let column = before[line_start..].chars().count() + 1;
    (line, column)
}
