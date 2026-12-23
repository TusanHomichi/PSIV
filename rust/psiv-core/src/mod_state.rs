//! Mod-namespaced persistent state (`<mod_id>:<name>` flags and `i64` variables).
//!
//! Kept separate from retail [`crate::StateSnapshot`] and `.sram` bytes so
//! vanilla and retail saves remain byte-immutable while story mods lift the
//! 512-flag ceiling and avoid cross-mod collisions. Persisted atomically in a
//! per-slot sidecar (`slot_N.mod_state.json`) by `psiv-runtime`.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt;

use crate::GameState;

/// Maximum length in ASCII bytes of either the `<mod_id>` or `<name>` segment.
pub const MAX_MOD_KEY_SEGMENT_LEN: usize = 64;

/// Failure validating a `<mod_id>:<name>` key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModKeyError {
    /// The offending key.
    pub key: String,
    /// Why it was rejected.
    pub reason: &'static str,
}

impl fmt::Display for ModKeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "invalid mod state key `{}`: {} (expected `<mod_id>:<name>`)",
            self.key, self.reason
        )
    }
}

impl std::error::Error for ModKeyError {}

/// Validates a namespaced mod flag or variable key (`<mod_id>:<name>`).
///
/// - `<mod_id>`: 1..=64 ASCII bytes, starting with `[a-z0-9]`, followed by
///   `[a-z0-9._-]`.
/// - `<name>`: 1..=64 ASCII bytes, starting with `[a-zA-Z0-9_]`, followed by
///   `[a-zA-Z0-9._-]`.
/// - Exactly one `:` separator.
pub fn validate_mod_key(key: &str) -> Result<(), ModKeyError> {
    let fail = |reason: &'static str| {
        Err(ModKeyError {
            key: key.to_owned(),
            reason,
        })
    };
    let Some((mod_id, name)) = key.split_once(':') else {
        return fail("missing `:` namespace separator");
    };
    if name.contains(':') {
        return fail("must contain exactly one `:` separator");
    }
    if mod_id.is_empty() || mod_id.len() > MAX_MOD_KEY_SEGMENT_LEN {
        return fail("mod_id segment must be 1..=64 ASCII characters");
    }
    let id_bytes = mod_id.as_bytes();
    if !(id_bytes[0].is_ascii_lowercase() || id_bytes[0].is_ascii_digit()) {
        return fail("mod_id must start with a lowercase ASCII letter or digit");
    }
    if !id_bytes
        .iter()
        .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'_'))
    {
        return fail("mod_id may contain only lowercase ASCII letters, digits, `.`, `-`, `_`");
    }
    if name.is_empty() || name.len() > MAX_MOD_KEY_SEGMENT_LEN {
        return fail("name segment must be 1..=64 ASCII characters");
    }
    let name_bytes = name.as_bytes();
    if !(name_bytes[0].is_ascii_alphanumeric() || name_bytes[0] == b'_') {
        return fail("name must start with an ASCII letter, digit, or `_`");
    }
    if !name_bytes
        .iter()
        .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    {
        return fail("name may contain only ASCII letters, digits, `.`, `-`, `_`");
    }
    Ok(())
}

/// Comparison predicate for [`crate::SceneOp::BranchModVar`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModVarCmp {
    /// `==`.
    Equal,
    /// `!=`.
    NotEqual,
    /// `<`.
    Less,
    /// `<=`.
    LessOrEqual,
    /// `>`.
    Greater,
    /// `>=`.
    GreaterOrEqual,
}

impl ModVarCmp {
    /// Evaluates `lhs <cmp> rhs`.
    #[must_use]
    pub const fn matches(self, lhs: i64, rhs: i64) -> bool {
        match self {
            Self::Equal => lhs == rhs,
            Self::NotEqual => lhs != rhs,
            Self::Less => lhs < rhs,
            Self::LessOrEqual => lhs <= rhs,
            Self::Greater => lhs > rhs,
            Self::GreaterOrEqual => lhs >= rhs,
        }
    }
}

/// Scene instructions reading or mutating [`ModState`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModStateOp {
    /// Set or clear a mod-namespaced flag (`<mod_id>:<name>`).
    SetFlag {
        /// Namespaced flag key (`<mod_id>:<name>`).
        key: Cow<'static, str>,
        /// Target boolean value.
        value: bool,
    },
    /// Branch on a mod-namespaced flag (`<mod_id>:<name>`).
    BranchFlag {
        /// Namespaced flag key (`<mod_id>:<name>`).
        key: Cow<'static, str>,
        /// Op index taken when set.
        if_set: usize,
        /// Op index taken when clear.
        if_clear: usize,
    },
    /// Set a mod-namespaced signed 64-bit counter (`<mod_id>:<name>`).
    SetVar {
        /// Namespaced variable key (`<mod_id>:<name>`).
        key: Cow<'static, str>,
        /// Value to store (`0` clears the entry).
        value: i64,
    },
    /// Add `delta` (saturating) to a mod-namespaced counter (`<mod_id>:<name>`).
    AddVar {
        /// Namespaced variable key (`<mod_id>:<name>`).
        key: Cow<'static, str>,
        /// Signed delta to add.
        delta: i64,
    },
    /// Branch on comparing a mod-namespaced counter against `value`.
    BranchVar {
        /// Namespaced variable key (`<mod_id>:<name>`).
        key: Cow<'static, str>,
        /// Comparison predicate (`var <cmp> value`).
        cmp: ModVarCmp,
        /// Right-hand comparison operand.
        value: i64,
        /// Op index taken when the comparison holds.
        if_true: usize,
        /// Op index taken otherwise.
        if_false: usize,
    },
}

/// Namespaced mod flags and signed 64-bit integer counters held beside retail
/// [`GameState`].
///
/// Unset flags read as `false` and unset variables read as `0`. Clearing a
/// flag or setting a variable to `0` removes the entry so the default state is
/// canonically empty (no sidecar file is written for vanilla or untouched
/// runs).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModState {
    flags: BTreeMap<String, bool>,
    vars: BTreeMap<String, i64>,
}

impl ModState {
    /// An empty mod state with no set flags or nonzero variables.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            flags: BTreeMap::new(),
            vars: BTreeMap::new(),
        }
    }

    /// Reconstructs a validated [`ModState`] from raw maps, rejecting invalid
    /// keys and dropping default (`false` / `0`) entries.
    pub fn from_parts(
        flags: BTreeMap<String, bool>,
        vars: BTreeMap<String, i64>,
    ) -> Result<Self, ModKeyError> {
        let mut out = Self::new();
        for (key, value) in flags {
            validate_mod_key(&key)?;
            if value {
                out.flags.insert(key, true);
            }
        }
        for (key, value) in vars {
            validate_mod_key(&key)?;
            if value != 0 {
                out.vars.insert(key, value);
            }
        }
        Ok(out)
    }

    /// Whether no mod flags are set and no mod variables are nonzero.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.flags.is_empty() && self.vars.is_empty()
    }

    /// All currently set mod flags (`key -> true`) in deterministic key order.
    #[must_use]
    pub fn flags(&self) -> &BTreeMap<String, bool> {
        &self.flags
    }

    /// All currently nonzero mod variables (`key -> value`) in deterministic key order.
    #[must_use]
    pub fn vars(&self) -> &BTreeMap<String, i64> {
        &self.vars
    }

    /// Reads one mod flag (`false` if unset).
    #[must_use]
    pub fn flag(&self, key: &str) -> bool {
        self.flags.get(key).copied().unwrap_or(false)
    }

    /// Sets or clears one mod flag after validating its `<mod_id>:<name>` key.
    pub fn set_flag(&mut self, key: impl Into<String>, value: bool) -> Result<(), ModKeyError> {
        let key = key.into();
        validate_mod_key(&key)?;
        if value {
            self.flags.insert(key, true);
        } else {
            self.flags.remove(&key);
        }
        Ok(())
    }

    /// Reads one mod variable (`0` if unset).
    #[must_use]
    pub fn var(&self, key: &str) -> i64 {
        self.vars.get(key).copied().unwrap_or(0)
    }

    /// Sets one mod variable after validating its `<mod_id>:<name>` key.
    /// Setting `0` removes the key so default state stays canonical.
    pub fn set_var(&mut self, key: impl Into<String>, value: i64) -> Result<(), ModKeyError> {
        let key = key.into();
        validate_mod_key(&key)?;
        if value == 0 {
            self.vars.remove(&key);
        } else {
            self.vars.insert(key, value);
        }
        Ok(())
    }

    /// Adds `delta` (saturating) to one mod variable and returns the new value.
    pub fn add_var(&mut self, key: impl Into<String>, delta: i64) -> Result<i64, ModKeyError> {
        let key = key.into();
        validate_mod_key(&key)?;
        let next = self.var(&key).saturating_add(delta);
        if next == 0 {
            self.vars.remove(&key);
        } else {
            self.vars.insert(key, next);
        }
        Ok(next)
    }
}

impl GameState {
    /// Mod-namespaced flags and integer counters attached to this state.
    #[must_use]
    pub fn mod_state(&self) -> &ModState {
        &self.mod_state
    }

    /// Mutable access to mod-namespaced flags and integer counters.
    pub fn mod_state_mut(&mut self) -> &mut ModState {
        &mut self.mod_state
    }

    /// Reads one mod-namespaced flag (`false` when unset).
    #[must_use]
    pub fn mod_flag(&self, key: &str) -> bool {
        self.mod_state.flag(key)
    }

    /// Sets or clears one mod-namespaced flag.
    pub fn set_mod_flag(&mut self, key: impl Into<String>, value: bool) -> Result<(), ModKeyError> {
        self.mod_state.set_flag(key, value)
    }

    /// Reads one mod-namespaced integer variable (`0` when unset).
    #[must_use]
    pub fn mod_var(&self, key: &str) -> i64 {
        self.mod_state.var(key)
    }

    /// Sets one mod-namespaced integer variable.
    pub fn set_mod_var(&mut self, key: impl Into<String>, value: i64) -> Result<(), ModKeyError> {
        self.mod_state.set_var(key, value)
    }

    /// Adds `delta` (saturating) to one mod-namespaced integer variable.
    pub fn add_mod_var(&mut self, key: impl Into<String>, delta: i64) -> Result<i64, ModKeyError> {
        self.mod_state.add_var(key, delta)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_validation_enforces_namespace_format() {
        for ok in [
            "my-mod:intro_seen",
            "story.1:chapter-2.count",
            "a:_flag",
            "mod_0:QuestFlag1",
        ] {
            assert!(validate_mod_key(ok).is_ok(), "expected valid key `{ok}`");
        }
        for bad in [
            "",
            "no_colon",
            ":missing_mod",
            "my-mod:",
            "MyMod:upper_mod_id",
            "-bad:flag",
            "my-mod:two:colons",
            "my-mod:has space",
            "my-mod:-leading_dash",
            &format!("{}:ok", "a".repeat(MAX_MOD_KEY_SEGMENT_LEN + 1)),
            &format!("ok:{}", "b".repeat(MAX_MOD_KEY_SEGMENT_LEN + 1)),
        ] {
            assert!(
                validate_mod_key(bad).is_err(),
                "expected invalid key `{bad}`"
            );
        }
    }

    #[test]
    fn mod_state_normalizes_defaults_and_saturates_add() {
        let mut state = ModState::new();
        assert!(state.is_empty());
        assert!(!state.flag("story:seen"));
        assert_eq!(state.var("story:score"), 0);

        state.set_flag("story:seen", true).unwrap();
        assert!(state.flag("story:seen"));
        assert!(!state.is_empty());

        state.set_flag("story:seen", false).unwrap();
        assert!(!state.flag("story:seen"));
        assert!(state.is_empty());

        assert_eq!(state.add_var("story:score", 5).unwrap(), 5);
        assert_eq!(state.add_var("story:score", -5).unwrap(), 0);
        assert!(state.is_empty());

        state.set_var("story:cap", i64::MAX - 2).unwrap();
        assert_eq!(state.add_var("story:cap", 10).unwrap(), i64::MAX);
        assert!(ModVarCmp::Equal.matches(i64::MAX, i64::MAX));
        assert!(ModVarCmp::Greater.matches(5, 4));
        assert!(ModVarCmp::LessOrEqual.matches(-1, -1));
    }

    #[test]
    fn from_parts_rejects_bad_keys_and_drops_defaults() {
        let mut flags = BTreeMap::new();
        flags.insert("story:off".to_owned(), false);
        flags.insert("story:on".to_owned(), true);
        let mut vars = BTreeMap::new();
        vars.insert("story:zero".to_owned(), 0);
        vars.insert("story:stage".to_owned(), 2);

        let state = ModState::from_parts(flags, vars).unwrap();
        assert_eq!(state.flags().len(), 1);
        assert!(state.flag("story:on"));
        assert_eq!(state.vars().len(), 1);
        assert_eq!(state.var("story:stage"), 2);

        let mut bad = BTreeMap::new();
        bad.insert("unscoped".to_owned(), true);
        assert!(ModState::from_parts(bad, BTreeMap::new()).is_err());
    }
}
