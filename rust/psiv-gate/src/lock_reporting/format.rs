//! Pure human-readable formatting for lock durations, wait lines, periodic
//! still-waiting lines, gate wait/refusal messages, and runner wait labels.

use super::observer::{HolderObservation, normalize_mode};
use std::path::Path;
use std::time::Duration;

/// Queue priority rank for a heavy-lock waiter (lowest served first).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum WaitRank {
    /// Full gate run (rank 0).
    Gate = 0,
    /// Priority waiter (`--priority` / `PSIV_LOCK_PRIORITY=1`, rank 1).
    Priority = 1,
    /// Normal waiter (rank 2).
    Normal = 2,
}

impl WaitRank {
    /// Human suffix added to the waiter's lock class, or `None` for normal
    /// waiters.
    #[must_use]
    pub const fn label(self) -> Option<&'static str> {
        match self {
            Self::Gate => Some("gate"),
            Self::Priority => Some("priority"),
            Self::Normal => None,
        }
    }
}

/// Queue counts ahead of the current waiter, supplied by the caller without
/// triggering any discovery.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct QueueSummary {
    pub ahead: usize,
    pub priority: usize,
    pub gates: usize,
}

impl QueueSummary {
    /// Construct a queue summary from explicit counts.
    #[must_use]
    pub const fn new(ahead: usize, priority: usize, gates: usize) -> Self {
        Self {
            ahead,
            priority,
            gates,
        }
    }

    /// Tally a queue summary from the ranks of the waiters currently ahead.
    #[must_use]
    pub fn from_ahead_ranks(ranks: impl IntoIterator<Item = WaitRank>) -> Self {
        let mut summary = Self::default();
        for rank in ranks {
            summary.ahead += 1;
            match rank {
                WaitRank::Gate => summary.gates += 1,
                WaitRank::Priority => summary.priority += 1,
                WaitRank::Normal => {}
            }
        }
        summary
    }
}

/// Format an elapsed duration for a person, keeping unknown durations explicit.
///
/// - `None` -> `"?"`
/// - `< 60 s` -> half-to-even whole seconds (`"0 s"`..`"59 s"`), promoting a
///   rounded `60 s` at `59.5 s..60 s` to `"1 min"`
/// - `< 60 min` -> floored whole minutes (`"1 min"`..`"59 min"`)
/// - `>= 60 min` -> floored hours and zero-padded minutes (`"1 h 00 min"`,
///   `"2 h 05 min"`)
#[must_use]
pub fn format_duration(duration: Option<Duration>) -> String {
    let Some(elapsed) = duration else {
        return "?".to_owned();
    };
    let secs = elapsed.as_secs();
    if secs < 60 {
        let nanos = elapsed.subsec_nanos();
        // Half-to-even rounding to nearest whole second.
        let round_up = nanos > 500_000_000 || (nanos == 500_000_000 && (secs & 1) == 1);
        let rounded = secs + u64::from(round_up);
        return if rounded >= 60 {
            "1 min".to_owned()
        } else {
            format!("{rounded} s")
        };
    }
    let minutes = secs / 60;
    if minutes < 60 {
        format!("{minutes} min")
    } else {
        format!("{} h {:02} min", minutes / 60, minutes % 60)
    }
}

/// Format `this waiter: <description>` from a lock class and [`WaitRank`].
#[must_use]
pub fn waiter_description(lock_class: &str, rank: WaitRank) -> String {
    let class = normalize_mode(lock_class);
    match rank.label() {
        Some(label) => format!("{class}, {label}"),
        None => class,
    }
}

/// Format the periodic still-waiting line from completed values only.
///
/// Discovery never runs during formatting: `None` renders as
/// `holder diagnostics pending`, whereas `Some(&[])` renders as `held by nobody`.
#[must_use]
pub fn still_line(
    lock: &Path,
    waited: Option<Duration>,
    observation: Option<&[HolderObservation]>,
) -> String {
    let prefix = format!(
        "still waiting for {} after {}",
        lock.display(),
        format_duration(waited)
    );
    let Some(holders) = observation else {
        return format!("{prefix}; holder diagnostics pending");
    };
    if holders.is_empty() {
        return format!("{prefix}; held by nobody");
    }
    let formatted = holders
        .iter()
        .map(|holder| {
            let mode = normalize_mode(&holder.mode);
            let command = if holder.command.is_empty() {
                "?"
            } else {
                holder.command.as_str()
            };
            format!(
                "pid {} ({mode}, up {}): {command}",
                holder.pid,
                format_duration(holder.age)
            )
        })
        .collect::<Vec<_>>()
        .join("; ");
    format!("{prefix}; held by {formatted}")
}

/// Format the queue-status waiting line from caller-supplied policy and an
/// optional completed holder observation.
#[must_use]
pub fn wait_line(
    lock: &Path,
    description: &str,
    queue: QueueSummary,
    observation: Option<&[HolderObservation]>,
) -> String {
    let held = match observation {
        None => "holder diagnostics pending".to_owned(),
        Some([]) => "held by pid none".to_owned(),
        Some(holders) => {
            let formatted = holders
                .iter()
                .map(|holder| format!("{} ({})", holder.pid, normalize_mode(&holder.mode)))
                .collect::<Vec<_>>()
                .join(", ");
            format!("held by pid {formatted}")
        }
    };
    format!(
        "waiting for {}; {held}; {} waiter(s) ahead, {} of them priority, {} gate(s); this waiter: {description}",
        lock.display(),
        queue.ahead,
        queue.priority,
        queue.gates
    )
}

/// Format the initial waiting line emitted on stdout when a gate waits for its
/// lock (`--wait`).
#[must_use]
pub fn gate_wait_line(lock: &Path) -> String {
    format!(
        "gate: waiting for {}; holder diagnostics pending",
        lock.display()
    )
}

/// Format the refusal message when a non-waiting gate finds its lock held.
#[must_use]
pub fn gate_refusal_line(lock: &Path, holder_pids: &[u32], reason: &str) -> String {
    let holders = if holder_pids.is_empty() {
        "unknown".to_owned()
    } else {
        holder_pids
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    };
    format!(
        "gate refuses to start: another gate (pid {holders}) holds {} ({reason}); heavy runs are serialized one at a time",
        lock.display()
    )
}

/// Format the path-free runner wait description (`PROJ_WAIT_DIR`) for a
/// heavy-lock waiter. Never includes a filesystem path because a runner may
/// surface this string outside the machine.
#[must_use]
pub fn heavy_lock_runner_label(lock_class: &str) -> String {
    format!(
        "PSIV's heavy-run lock ({} class)",
        normalize_mode(lock_class)
    )
}
