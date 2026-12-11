//! What a document may not hold, `psiv-check docs`'s record rules: no run
//! log, dated receipt ledger or task graph in a document (issue #119), no lane
//! name in a code comment or docstring (issue #120), and no pinned version
//! copied out of its pin file (issue #133).
//!
//! Each case runs the binary in a throwaway repository built for it: negative
//! controls named by file and line, and the shapes the rules let through.

mod common;

use common::{docs, lines};

// Issue #119: no run log, dated receipt ledger or task graph in a document.

#[test]
fn a_run_log_file_name() {
    for name in [
        "docs/campaign/RUNNER_LOG_KURAN.md",
        "docs/run-log.md",
        "docs/LANE_LOGS.md",
    ] {
        let run = docs(&[(name, &lines(&["# Runs"]))]);
        assert_eq!(run.code, 1, "{name}: {}", run.out);
        assert!(
            run.has(&format!("{name}:1: run record file name")),
            "{}",
            run.out
        );
    }
}

/// The deleted records, by name and first lines (`git show 0faa91b^:<path>`,
/// and `3ea02d7^` for the last two). Each is refused by its name or title.
/// The lane ledger's tool name is spelled `AGENT` here, as tracked files name
/// no vendor; its refusal reads only `LANES` and "ledger".
const DELETED_RECORDS: [(&str, &[&str]); 14] = [
    (
        "docs/campaign/NATIVE_PLAYABILITY.md",
        &["# Native playability — evidence ledger"],
    ),
    (
        "docs/campaign/PLAYABILITY_ACADEMY.md",
        &[
            "_Academy — part of the [native playability ledger](NATIVE_PLAYABILITY.md); see the [documentation index](../README.md)._",
            "",
            "## Native combat continuation",
        ],
    ),
    (
        "docs/campaign/PLAYABILITY_ALSHLINE_ZEMA.md",
        &[
            "_Alshline and Zema — part of the [native playability ledger](NATIVE_PLAYABILITY.md); see the [documentation index](../README.md)._",
            "",
            "## Connected Alshline progression",
        ],
    ),
    (
        "docs/campaign/PLAYABILITY_FOUNDATIONS.md",
        &[
            "_Foundations and audit — part of the [native playability ledger](NATIVE_PLAYABILITY.md); see the [documentation index](../README.md)._",
            "",
            "## Audit context",
        ],
    ),
    (
        "docs/campaign/PLAYABILITY_HOLT_TONOE.md",
        &[
            "_Holt and Tonoe — part of the [native playability ledger](NATIVE_PLAYABILITY.md); see the [documentation index](../README.md)._",
            "",
            "## Field TECH and SKILL recovery",
        ],
    ),
    (
        "docs/campaign/RUNNER_HALTS_EARLY.md",
        &["# Early runner halt receipts (H1–H16)"],
    ),
    (
        "docs/campaign/RUNNER_LOG_ZELAN.md",
        &["# Runner log: the Zelan arc (C4, M23)"],
    ),
    (
        "docs/campaign/AIEDO.md",
        &["# Aiedo arrival (`$54`) — campaign segment ledger"],
    ),
    ("docs/records/AGENT_LANES.md", &["# Agent lane ledger"]),
    (
        "docs/records/WORKFLOW_SETUP.md",
        &["# Workflow setup ledger"],
    ),
    (
        "docs/records/REDSHIRT_BATTLE.md",
        &["# Redshirt battle-decision experiment (archived)"],
    ),
    (
        "docs/records/history/2026-08-14-origin.md",
        &["# Origin conversation (recovered 2026-08-14)"],
    ),
    ("docs/DISPATCH.md", &["# Dispatch tiers (2026-08-15)"]),
    (
        "docs/IMPLEMENTATION_HISTORY.md",
        &["# Implementation archive"],
    ),
];

#[test]
fn the_deleted_records_are_refused() {
    for (name, body) in DELETED_RECORDS {
        let run = docs(&[(name, &lines(body))]);
        assert_eq!(run.code, 1, "{name}: {}", run.out);
        let refused = ["run record file name", "run record title", "dated title"]
            .iter()
            .any(|why| run.has(&format!("{name}:1: {why}")));
        assert!(refused, "{name}: {}", run.out);
    }
}

#[test]
fn a_record_title() {
    for (title, word) in [
        ("# Runner log: the Zelan arc", "log"),
        ("# Lane receipts", "receipts"),
        ("# Implementation history", "history"),
        ("# Lane and integration history", "history"),
        ("# Run histories", "histories"),
        ("# Field journal", "journal"),
    ] {
        let run = docs(&[("docs/notes.md", &lines(&["", title, "", "Text."]))]);
        assert_eq!(run.code, 1, "{title}: {}", run.out);
        assert!(
            run.has(&format!("docs/notes.md:2: run record title ({word})")),
            "{}",
            run.out
        );
    }
}

#[test]
fn a_dated_title() {
    let run = docs(&[("docs/tiers.md", &lines(&["# Dispatch tiers (2026-08-15)"]))]);
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(
        run.has("docs/tiers.md:1: dated title (2026-08-15)"),
        "{}",
        run.out
    );
}

#[test]
fn message_log_and_lore_history_documents_pass() {
    let run = docs(&[
        (
            "docs/battle/MESSAGE_LOG.md",
            &lines(&[
                "# The battle message log",
                "",
                "## Log lines",
                "",
                "Each line is a window.",
            ]),
        ),
        ("docs/scenes/LOG_WINDOW.md", &lines(&["# Log window"])),
        (
            "docs/scenes/ALGO_HISTORY.md",
            &lines(&["# The history of Algo", "", "The thousand-year cycle."]),
        ),
    ]);
    assert_eq!(run.code, 0, "{}", run.out);
}

#[test]
fn a_receipt_ledger_file_name() {
    let run = docs(&[
        ("docs/LANE_LEDGER.md", &lines(&["# Lanes"])),
        ("docs/receipts.md", &lines(&["# Receipts"])),
    ]);
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(
        run.has("docs/LANE_LEDGER.md:1: run record file name (LEDGER)"),
        "{}",
        run.out
    );
    assert!(
        run.has("docs/receipts.md:1: run record file name (RECEIPTS)"),
        "{}",
        run.out
    );
}

#[test]
fn a_dated_receipt_table() {
    let run = docs(&[(
        "docs/notes.md",
        &lines(&[
            "# Notes",
            "",
            "| date | lane | outcome |",
            "|---|---|---|",
            "| 2026-09-23 | bake-D | accepted |",
            "| 2026-09-24 | ab-F | accepted |",
            "| 2026-09-24 | ab-G | sent back |",
        ]),
    )]);
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(
        run.has("docs/notes.md:5: dated receipt ledger (3 table rows open with a date)"),
        "{}",
        run.out
    );
}

#[test]
fn a_task_graph_block() {
    for (key, body) in [
        (
            "nodes",
            &[
                "outcome: a route",
                "nodes:",
                "  - id: C1",
                "    state: ready",
            ][..],
        ),
        ("depends_on", &["- id: C2", "  depends_on: [C1]"][..]),
        ("next_action", &["plan:", "  next_action: C3"][..]),
    ] {
        let text = lines(&[&["# Plan", "", "```yaml"][..], body, &["```"][..]].concat());
        let run = docs(&[("docs/plan.md", &text)]);
        assert_eq!(run.code, 1, "{key}: {}", run.out);
        assert!(
            run.has(&format!(
                "docs/plan.md:3: yaml block is a task graph ({key})"
            )),
            "{}",
            run.out
        );
    }
}

#[test]
fn a_run_evidence_path() {
    let run = docs(&[(
        "docs/notes.md",
        &lines(&[
            "# Notes",
            "",
            "Transcripts are in `build/lane-evidence/run.log`.",
            "",
            "```bash",
            "ls build/x86-evidence/",
            "```",
        ]),
    )]);
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(
        run.has("docs/notes.md:3: run evidence path (build/lane-evidence)"),
        "{}",
        run.out
    );
    assert!(
        run.has("docs/notes.md:6: run evidence path (build/x86-evidence)"),
        "{}",
        run.out
    );
}

#[test]
fn a_lane_name() {
    let run = docs(&[(
        "docs/notes.md",
        &lines(&[
            "# Notes",
            "",
            "oracle-lane's camera columns: `leader - camera_FG` is exactly (152, 88) on",
            "seated through battle-scout-lane's path; the render half is core-lane's.",
            "Moved (lane A4), and lanes P88b and c9 agreed.",
        ]),
    )]);
    assert_eq!(run.code, 1, "{}", run.out);
    for found in [
        "docs/notes.md:3: lane name (oracle-lane's)",
        "docs/notes.md:4: lane name (battle-scout-lane's)",
        "docs/notes.md:4: lane name (core-lane's)",
        "docs/notes.md:5: lane name (lane A4)",
        "docs/notes.md:5: lane name (lanes P88b)",
    ] {
        assert!(run.has(found), "{found}: {}", run.out);
    }
}

#[test]
fn lane_as_a_word_passes() {
    let run = docs(&[(
        "docs/notes.md",
        &lines(&[
            "# Notes",
            "",
            "A lane is a branch and a worktree; each lane runs the fast gate.",
            "The planner keeps one lane per road (`lane_of`), and the lanes merge in order.",
        ]),
    )]);
    assert_eq!(run.code, 0, "{}", run.out);
}

#[test]
fn a_timestamped_receipt_directory() {
    let run = docs(&[(
        "docs/notes.md",
        &lines(&[
            "# Notes",
            "",
            "12/12 (receipt",
            "`build/certify/20261006T230810Z-1b01ee7/`).",
            "Gate: build/gate/20261018T025426Z-3bddabae1a684f30c10fa66987de76700ddc308f.",
        ]),
    )]);
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(
        run.has("docs/notes.md:4: run evidence path (build/certify/20261006T230810Z-1b01ee7)"),
        "{}",
        run.out
    );
    assert!(
        run.has("docs/notes.md:5: run evidence path (build/gate/20261018T025426Z-"),
        "{}",
        run.out
    );
}

#[test]
fn an_archived_lane_build() {
    let run = docs(&[(
        "docs/notes.md",
        &lines(&[
            "# Notes",
            "",
            "The capture is in `build/lanes/p88b/forced/`.",
        ]),
    )]);
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(
        run.has("docs/notes.md:3: run evidence path (build/lanes)"),
        "{}",
        run.out
    );
}

#[test]
fn where_receipts_go_passes() {
    let run = docs(&[(
        "docs/notes.md",
        &lines(&[
            "# Notes",
            "",
            "Each run writes `build/gate/<UTC stamp>-<sha>/` and",
            "`build/certify/`; captures go to `build/forced/helex`, `build/lanesplit`.",
        ]),
    )]);
    assert_eq!(run.code, 0, "{}", run.out);
}

#[test]
fn research_shapes_pass() {
    let run = docs(&[
        (
            "docs/source-notes/battle.md",
            &lines(&[
                "# Battle",
                "",
                "## 2026-10-03 - Rounds that open no party command window",
                "",
                "## 2026-09-24 - The vehicle's own attack",
                "",
                "## 2026-09-12 - Battle items",
                "",
                "| ability | captured |",
                "|---|---|",
                "| VOL | 2026-10-15, three fixtures |",
                "| 2026-09-23 | one dated row |",
                "| 2026-09-24 | and a second |",
                "",
                "```yaml",
                "formation: 0x1E1",
                "rounds: [1, 2]",
                "```",
                "",
                "Captures go to `build/forced/helex` and `build/sweep`.",
            ]),
        ),
        ("CHANGELOG.md", &lines(&["# Changes"])),
        ("docs/CATALOG.md", &lines(&["# Catalog"])),
    ]);
    assert_eq!(run.code, 0, "{}", run.out);
}

// Issue #120 in code: a lane name in a comment or docstring is refused; the
// same words in a string, an identifier or shell's `$#` are not.

#[test]
fn the_old_lines_are_refused() {
    // The lines 4d6d01e and the #120 sweep reworded, as they were.
    let run = docs(&[
        ("README.md", "# R\n"),
        (
            "psiv_tools/map_effects/anchors.py",
            "#: `$F140` name is under review -- core-lane's map-load scout finds that bank\n",
        ),
        (
            "tests/test_map_effects.py",
            "class TestFlagClears:\n    \"\"\"Map-load flag clears, and the table core-lane transcribed by hand.\"\"\"\n",
        ),
        (
            "tests/test_npc_commands.py",
            "def f():\n    # The NPC scene-lane traced: `moveq #1,d7` before the move call.\n    return 1\n",
        ),
        (
            "rust/psiv-core/src/battle/enemy_damage/routes/endgame.rs",
            "//! The damage arms after the Air Castle (lane A6): the Weapon Plant, Vahal Fort\n",
        ),
    ]);
    assert_eq!(run.code, 1, "{}", run.out);
    for found in [
        "psiv_tools/map_effects/anchors.py:1: lane name (core-lane's)",
        "tests/test_map_effects.py:2: lane name (core-lane)",
        "tests/test_npc_commands.py:2: lane name (scene-lane)",
        "rust/psiv-core/src/battle/enemy_damage/routes/endgame.rs:1: lane name (lane A6)",
    ] {
        assert!(run.has(found), "{found}: {}", run.out);
    }
}

#[test]
fn every_comment_form() {
    let run = docs(&[
        ("README.md", "# R\n"),
        (
            "a.rs",
            &lines(&[
                "let x = 1; // lane A5 read it",
                "/* the C8-lane's",
                "   block */ let y = '\"'; // and lane S7",
            ]),
        ),
        ("b.gd", &lines(&["var x = 1  # lane O1's capture"])),
        ("c.sh", &lines(&["#!/bin/bash", "echo hi  # lanes C4, M23"])),
    ]);
    assert_eq!(run.code, 1, "{}", run.out);
    for found in [
        "a.rs:1: lane name (lane A5)",
        "a.rs:2: lane name (C8-lane's)",
        "a.rs:3: lane name (lane S7)",
        "b.gd:1: lane name (lane O1)",
        "c.sh:2: lane name (lanes C4)",
    ] {
        assert!(run.has(found), "{found}: {}", run.out);
    }
}

#[test]
fn a_block_comment_is_followed_across_lines_without_the_word() {
    let run = docs(&[
        ("README.md", "# R\n"),
        (
            "a.rs",
            &lines(&[
                "/* a block",
                "   that runs on",
                "   past the C8-lane */ let x = 1;",
            ]),
        ),
        (
            "b.rs",
            &lines(&["/* closed */ let x = 1;", "let s = \"C8-lane\";"]),
        ),
    ]);
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(run.has("a.rs:3: lane name (C8-lane)"), "{}", run.out);
    assert!(!run.has("b.rs"), "{}", run.out);
}

/// Issue #888: the hand-rolled quote reader took a quote inside a raw
/// string for its end and read the rest of the line as a comment.
#[test]
fn a_quote_inside_a_raw_string_ends_nothing() {
    let run = docs(&[
        ("README.md", "# R\n"),
        (
            "a.rs",
            &lines(&["let s = r#\"a \" // lane A5\"#; // lane A6"]),
        ),
    ]);
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(run.has("a.rs:1: lane name (lane A6)"), "{}", run.out);
    assert!(!run.has("lane A5"), "{}", run.out);
}

#[test]
fn a_python_docstring_and_comment_are_read_and_a_string_is_not() {
    let run = docs(&[
        ("README.md", "# R\n"),
        (
            "a.py",
            &lines(&[
                "\"\"\"Module notes from",
                "lane B2.\"\"\"",
                "X = 'lane B3'",
                "def f():",
                "    '''from lane B4'''",
                "    return 1  # lane B5",
                "Y = f'''{X} lane B6'''",
            ]),
        ),
    ]);
    assert_eq!(run.code, 1, "{}", run.out);
    for found in [
        "a.py:2: lane name (lane B2)",
        "a.py:5: lane name (lane B4)",
        "a.py:6: lane name (lane B5)",
    ] {
        assert!(run.has(found), "{found}: {}", run.out);
    }
    for passed in ["lane B3", "lane B6"] {
        assert!(!run.has(passed), "{passed}: {}", run.out);
    }
}

#[test]
fn strings_identifiers_and_shell_counts_pass() {
    let run = docs(&[
        ("README.md", "# R\n"),
        (
            "a.py",
            &lines(&[
                "RESULT = 'include an out-of-lane ability'",
                "out_of_lane = 1",
            ]),
        ),
        (
            "b.rs",
            &lines(&["const S: &str = \"lane A6 // not a comment\";"]),
        ),
        ("c.sh", &lines(&["echo \"$# args, lane A6\"", "n=${#x}"])),
    ]);
    assert_eq!(run.code, 0, "{}", run.out);
}

// Issue #133: a document points at a pin file instead of copying its version.

const PINS: [(&str, &str); 2] = [
    (".godot-version", "4.7.1\n"),
    ("rust-toolchain.toml", "[toolchain]\nchannel = \"1.97.1\"\n"),
];

#[test]
fn a_pinned_version_written_out() {
    let readme = lines(&[
        "# Game",
        "",
        "| Godot | 4.7.1 | standard build |",
        "",
        "Rust 1.97.1 builds it.",
        "",
        "```bash",
        "export PSIV_GODOT=/opt/engine/v4.7.1/bin/engine",
        "```",
    ]);
    let run = docs(&[PINS[0], PINS[1], ("README.md", &readme)]);
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(
        run.has("README.md:3: pinned version 4.7.1 written out: point at .godot-version"),
        "{}",
        run.out
    );
    assert!(
        run.has("README.md:5: pinned version 1.97.1 written out: point at rust-toolchain.toml"),
        "{}",
        run.out
    );
    assert!(
        run.has("README.md:8: pinned version 4.7.1 written out"),
        "{}",
        run.out
    );
}

#[test]
fn other_versions_and_pointers_pass() {
    let readme = lines(&[
        "# Game",
        "",
        "Godot is the version in `.godot-version`; 4.6.1 is refused,",
        "and so are 4.7.10, 14.7.1 and 4.7.1.1; Rust is `rust-toolchain.toml`'s.",
    ]);
    let run = docs(&[PINS[0], PINS[1], ("README.md", &readme)]);
    assert_eq!(run.code, 0, "{}", run.out);
}

/// Issue #888: a pin file is parsed, so one that does not read is a problem,
/// not a version the check quietly picks out of it or goes without.
#[test]
fn an_unreadable_pin_file() {
    let run = docs(&[
        (".godot-version", "4.7.1 beta\n"),
        ("rust-toolchain.toml", "[toolchain\nchannel = \"1.97.1\"\n"),
        ("README.md", &lines(&["# Game"])),
    ]);
    assert_eq!(run.code, 1, "{}", run.out);
    for found in [
        ".godot-version:1: pinned version unreadable",
        "rust-toolchain.toml:1: pinned version unreadable",
    ] {
        assert!(run.has(found), "{found}: {}", run.out);
    }
}

#[test]
fn without_pin_files_nothing_is_pinned() {
    let run = docs(&[(
        "README.md",
        &lines(&["# Game", "", "Godot 4.7.1 and Rust 1.97.1."]),
    )]);
    assert_eq!(run.code, 0, "{}", run.out);
}
