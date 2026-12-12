//! The allowlist: events the census finds that have no scene, by tracking
//! issue. It may only shrink. A scene that lands removes its event from
//! [`ALLOW_GROUPS`], and [`ALLOWLIST_CEILING`] is lowered by hand; then
//! `psiv-check event-census --write` copies both into
//! `rust/psiv-core/tests/event_census.rs`.

use std::collections::BTreeMap;

/// A tracking issue an allowlist entry may name, and the area it covers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Issue {
    /// The GitHub issue number.
    pub number: u32,
    /// What the issue tracks, as the coverage document's count table names it.
    pub area: &'static str,
}

/// Trigger-fired events.
pub const ISSUE_TRIGGERS: u32 = 56;
/// `Event_GetAndRunDialogue2` callers.
pub const ISSUE_DIALOGUE2: u32 = 71;
/// Motavia side content.
pub const ISSUE_MOTAVIA: u32 = 81;
/// Vahal Fort and Weapon Plant.
pub const ISSUE_VAHAL: u32 = 82;
/// The Dezolis late arc.
pub const ISSUE_DEZOLIS: u32 = 83;

/// Every issue an allowlist entry may name, in the order the generated
/// sections list them.
pub const ISSUES: [Issue; 5] = [
    Issue {
        number: ISSUE_TRIGGERS,
        area: "trigger-fired events",
    },
    Issue {
        number: ISSUE_DIALOGUE2,
        area: "`Event_GetAndRunDialogue2` callers",
    },
    Issue {
        number: ISSUE_MOTAVIA,
        area: "Motavia side content",
    },
    Issue {
        number: ISSUE_VAHAL,
        area: "Vahal Fort and Weapon Plant",
    },
    Issue {
        number: ISSUE_DEZOLIS,
        area: "Dezolis late arc",
    },
];

/// The allowlist, by group: `(issue, reason, events)`. Each event takes its
/// group's reason.
pub const ALLOW_GROUPS: &[(u32, &str, &[u16])] = &[
    (ISSUE_TRIGGERS, "trigger-fired, no scene (issue #56)", &[]),
    (
        ISSUE_DIALOGUE2,
        "`Event_GetAndRunDialogue2` caller, no scene (issue #71)",
        &[],
    ),
    (
        ISSUE_MOTAVIA,
        "Motavia side content: Aiedo, Piata, Monsen, Mile, Zosa, the Plate System and Wreckage",
        &[],
    ),
    (ISSUE_DEZOLIS, "Dezolis late arc", &[]),
];

/// The most the allowlist may hold. Lower it when a scene lands; never raise it.
pub const ALLOWLIST_CEILING: usize = 0;

/// Event index -> `(issue, reason)`.
pub type Allowlist = BTreeMap<u16, (u32, &'static str)>;

/// [`ALLOW_GROUPS`], one entry per event.
pub fn allowlist() -> Allowlist {
    ALLOW_GROUPS
        .iter()
        .flat_map(|&(issue, reason, events)| {
            events.iter().map(move |&event| (event, (issue, reason)))
        })
        .collect()
}

/// Whether `number` is one of [`ISSUES`].
pub fn is_tracked(number: u32) -> bool {
    ISSUES.iter().any(|issue| issue.number == number)
}
