//! Gate documentation agreement (`psiv_check::gate_docs`):
//! `docs/DEVELOPMENT.md` (`## Run checks`), `rust/psiv-gate/commands.json`,
//! and the gate tier invariants agree.
//!
//! Command-list output of the compiled binary (`psiv-gate gate --list` and
//! `psiv-gate gate --fast --list`) against `commands.json` is verified in
//! `rust/psiv-gate/tests/gate_cli/main.rs`.

mod common;

use std::fs;

use common::{own_checkout, run_own};
use psiv_check::gate_docs::{
    self, CERTIFY_COMMAND, CERTIFY_KEY, COMMANDS, DEVELOPMENT, Inventory, STATIC_CHECK_KEYS,
    check_texts, run_checks_blocks,
};
use serde_json::{Value, json};

fn committed(name: &str) -> String {
    let path = psiv_testkit::repo_root().join(name);
    fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

fn committed_inventory() -> Inventory {
    Inventory::parse(&committed(COMMANDS)).unwrap_or_else(|error| panic!("{error}"))
}

fn render_development(full: &[String], fast: &[String]) -> String {
    format!(
        "# Build, run and verify\n\n\
         ## Run checks\n\n\
         Full gate:\n\n\
         ```bash\n\
         {}\n\
         ```\n\n\
         Fast tier:\n\n\
         ```bash\n\
         {}\n\
         ```\n",
        full.join("\n"),
        fast.join("\n"),
    )
}

fn json_inventory() -> Value {
    serde_json::from_str(&committed(COMMANDS)).expect("parse committed commands.json")
}

fn tier_commands_from_value(inventory: &Value, tier: &str) -> Vec<String> {
    inventory[tier]
        .as_array()
        .expect("tier array")
        .iter()
        .map(|key| {
            inventory["commands"][key.as_str().expect("command key string")]
                .as_str()
                .expect("command string")
                .to_owned()
        })
        .collect()
}

// ------------------------------------------------------------ committed tree

#[test]
fn committed_gate_commands_are_the_first_run_checks_block() {
    let development = committed(DEVELOPMENT);
    let inventory = committed_inventory();
    let full = inventory
        .resolve_tier("full")
        .unwrap_or_else(|errors| panic!("{}", errors.join("\n")));
    let blocks = run_checks_blocks(&development).unwrap_or_else(|error| panic!("{error}"));
    assert!(!blocks.is_empty(), "no full-gate block under ## Run checks");
    for command in &full {
        assert!(
            blocks[0].contains(command),
            "missing full command in first block: {command}"
        );
    }
    assert_eq!(blocks[0], full);

    let report = gate_docs::report(&psiv_testkit::repo_root(), true);
    assert!(report.problems.is_empty(), "{}", report.problems.join("\n"));
}

#[test]
fn committed_full_gate_certifies_and_fast_tier_does_not() {
    let inventory = committed_inventory();
    let full = inventory
        .resolve_tier("full")
        .unwrap_or_else(|errors| panic!("{}", errors.join("\n")));
    let fast = inventory
        .resolve_tier("fast")
        .unwrap_or_else(|errors| panic!("{}", errors.join("\n")));

    assert_eq!(
        inventory.commands.get(CERTIFY_KEY).map(String::as_str),
        Some(CERTIFY_COMMAND)
    );
    assert!(inventory.full.iter().any(|key| key == CERTIFY_KEY));
    assert!(full.iter().any(|command| command == CERTIFY_COMMAND));
    assert!(!inventory.fast.iter().any(|key| key == CERTIFY_KEY));
    assert!(!fast.iter().any(|command| command == CERTIFY_COMMAND));
}

#[test]
fn committed_fast_commands_are_the_second_run_checks_block() {
    let development = committed(DEVELOPMENT);
    let inventory = committed_inventory();
    let fast = inventory
        .resolve_tier("fast")
        .unwrap_or_else(|errors| panic!("{}", errors.join("\n")));
    let blocks = run_checks_blocks(&development).unwrap_or_else(|error| panic!("{error}"));
    assert!(
        blocks.len() >= 2,
        "no fast-tier block under ## Run checks (found {})",
        blocks.len()
    );
    assert_eq!(blocks[1], fast);
}

#[test]
fn committed_fast_tier_runs_the_full_gates_static_checks() {
    let inventory = committed_inventory();
    let full = inventory
        .resolve_tier("full")
        .unwrap_or_else(|errors| panic!("{}", errors.join("\n")));
    let fast = inventory
        .resolve_tier("fast")
        .unwrap_or_else(|errors| panic!("{}", errors.join("\n")));
    for key in STATIC_CHECK_KEYS {
        let command = inventory
            .commands
            .get(key)
            .unwrap_or_else(|| panic!("missing static check `{key}`"));
        assert!(full.contains(command), "full missing `{key}`");
        assert!(fast.contains(command), "fast missing `{key}`");
    }
}

#[test]
fn committed_both_tiers_run_all_cargo_test_binaries_after_a_failure() {
    let inventory = committed_inventory();
    for tier in ["full", "fast"] {
        let commands = inventory
            .resolve_tier(tier)
            .unwrap_or_else(|errors| panic!("{tier}: {}", errors.join("\n")));
        let cargo_tests: Vec<&str> = commands
            .iter()
            .map(String::as_str)
            .filter(|command| command.starts_with("cargo test "))
            .collect();
        assert_eq!(
            cargo_tests.len(),
            1,
            "{tier}: expected one cargo test command, got {cargo_tests:?}"
        );
        assert!(
            cargo_tests[0]
                .split_whitespace()
                .any(|word| word == "--no-fail-fast"),
            "{tier}: missing --no-fail-fast in {:?}",
            cargo_tests[0]
        );
    }
}

#[test]
fn psiv_check_docs_runs_gate_docs_on_own_checkout() {
    let Some(root) = own_checkout() else { return };
    let run = run_own(&root, &["docs"]);
    assert_eq!(run.code, 0, "{}", run.out);
    assert!(
        run.has(&format!(
            "gate docs: checked {DEVELOPMENT} against {COMMANDS}"
        )),
        "{}",
        run.out
    );
}

// --------------------------------------------------------- negative controls

#[test]
fn negative_control_drifted_or_commented_full_block_fails() {
    let commands = committed(COMMANDS);
    let inventory = committed_inventory();
    let full = inventory.resolve_tier("full").unwrap();
    let fast = inventory.resolve_tier("fast").unwrap();

    let mut extra = full.clone();
    extra.push("echo extra".to_owned());

    let mut commented = full.clone();
    commented.insert(0, "# run these in order".to_owned());

    let mut missing = full.clone();
    missing.pop();

    let mut reordered = full.clone();
    reordered.swap(0, 1);

    for (label, bad_full) in [
        ("extra command", extra),
        ("comment line", commented),
        ("missing command", missing),
        ("reordered commands", reordered),
    ] {
        let problems = check_texts(&render_development(&bad_full, &fast), &commands);
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains("first `bash` block")),
            "{label}: {problems:?}"
        );
    }
}

#[test]
fn negative_control_missing_or_drifted_fast_block_fails() {
    let commands = committed(COMMANDS);
    let inventory = committed_inventory();
    let full = inventory.resolve_tier("full").unwrap();
    let fast = inventory.resolve_tier("fast").unwrap();

    // Only one block under `## Run checks`.
    let one_block = format!(
        "# Dev\n\n## Run checks\n\n```bash\n{}\n```\n",
        full.join("\n")
    );
    let problems = check_texts(&one_block, &commands);
    assert!(
        problems
            .iter()
            .any(|problem| problem.contains("no fast-tier `bash` block")),
        "{problems:?}"
    );

    // Second block moved under a subsequent `##` heading must not count.
    let later_heading = format!(
        "# Dev\n\n## Run checks\n\n```bash\n{}\n```\n\n## Other section\n\n```bash\n{}\n```\n",
        full.join("\n"),
        fast.join("\n")
    );
    let problems = check_texts(&later_heading, &commands);
    assert!(
        problems
            .iter()
            .any(|problem| problem.contains("no fast-tier `bash` block")),
        "{problems:?}"
    );

    // Extra line, comment, or swapped order in the fast block.
    let mut commented = fast.clone();
    commented.push("# trailing note".to_owned());
    let mut swapped = fast.clone();
    swapped.swap(0, 1);

    for (label, bad_fast) in [("comment", commented), ("reordered", swapped)] {
        let problems = check_texts(&render_development(&full, &bad_fast), &commands);
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains("second `bash` block")),
            "{label}: {problems:?}"
        );
    }
}

#[test]
fn negative_control_certify_dropped_drifted_or_in_fast_tier_fails() {
    // 1. Certify dropped from full tier.
    let mut no_certify = json_inventory();
    no_certify["full"]
        .as_array_mut()
        .unwrap()
        .retain(|key| key.as_str() != Some(CERTIFY_KEY));
    let dev = render_development(
        &tier_commands_from_value(&no_certify, "full"),
        &tier_commands_from_value(&no_certify, "fast"),
    );
    let problems = check_texts(&dev, &no_certify.to_string());
    assert!(
        problems
            .iter()
            .any(|problem| problem.contains("`full` tier must include `certify`")),
        "{problems:?}"
    );

    // 2. Certify command string drifted.
    let mut drifted = json_inventory();
    drifted["commands"][CERTIFY_KEY] = json!(
        "PSIV_CAPTURE_SLOTS=4 cargo run --locked --quiet --manifest-path rust/Cargo.toml -p psiv-native-verify -- certify --jobs 1"
    );
    let dev = render_development(
        &tier_commands_from_value(&drifted, "full"),
        &tier_commands_from_value(&drifted, "fast"),
    );
    let problems = check_texts(&dev, &drifted.to_string());
    assert!(
        problems
            .iter()
            .any(|problem| problem.contains("`certify` command must be")),
        "{problems:?}"
    );

    // 3. Certify added to fast tier.
    let mut fast_certify = json_inventory();
    fast_certify["fast"]
        .as_array_mut()
        .unwrap()
        .push(json!(CERTIFY_KEY));
    let dev = render_development(
        &tier_commands_from_value(&fast_certify, "full"),
        &tier_commands_from_value(&fast_certify, "fast"),
    );
    let problems = check_texts(&dev, &fast_certify.to_string());
    assert!(
        problems
            .iter()
            .any(|problem| problem.contains("`fast` tier must not include `certify`")),
        "{problems:?}"
    );
}

#[test]
fn negative_control_missing_or_divergent_static_check_in_fast_tier_fails() {
    for key in STATIC_CHECK_KEYS {
        let mut dropped = json_inventory();
        dropped["fast"]
            .as_array_mut()
            .unwrap()
            .retain(|item| item.as_str() != Some(key));
        let dev = render_development(
            &tier_commands_from_value(&dropped, "full"),
            &tier_commands_from_value(&dropped, "fast"),
        );
        let problems = check_texts(&dev, &dropped.to_string());
        assert!(
            problems.iter().any(|problem| problem
                .contains(&format!("`fast` tier must run the full gate's `{key}`"))),
            "dropped {key}: {problems:?}"
        );
    }

    // Separate key in fast with a weaker fmt command must fail too.
    let mut diverged = json_inventory();
    diverged["commands"]["fast_fmt"] = json!("cargo fmt --check");
    for item in diverged["fast"].as_array_mut().unwrap() {
        if item.as_str() == Some("fmt") {
            *item = json!("fast_fmt");
        }
    }
    let dev = render_development(
        &tier_commands_from_value(&diverged, "full"),
        &tier_commands_from_value(&diverged, "fast"),
    );
    let problems = check_texts(&dev, &diverged.to_string());
    assert!(
        problems
            .iter()
            .any(|problem| problem.contains("`fast` tier must run the full gate's `fmt`")),
        "{problems:?}"
    );
}

#[test]
fn negative_control_cargo_test_without_no_fail_fast_or_wrong_count_fails() {
    for (label, bad_cmd) in [
        (
            "flag omitted",
            "cargo test --manifest-path rust/Cargo.toml --workspace",
        ),
        (
            "flag in shell comment",
            "cargo test --manifest-path rust/Cargo.toml --workspace # --no-fail-fast",
        ),
        (
            "flag after double dash",
            "cargo test --manifest-path rust/Cargo.toml --workspace -- --no-fail-fast",
        ),
        ("bare cargo test", "cargo test"),
    ] {
        let mut mutated = json_inventory();
        mutated["commands"]["test"] = json!(bad_cmd);
        let dev = render_development(
            &tier_commands_from_value(&mutated, "full"),
            &tier_commands_from_value(&mutated, "fast"),
        );
        let problems = check_texts(&dev, &mutated.to_string());
        assert!(
            problems.iter().any(|problem| problem
                .contains("`full` tier's `cargo test` command must pass `--no-fail-fast`")),
            "{label}: {problems:?}"
        );
        assert!(
            problems.iter().any(|problem| problem
                .contains("`fast` tier's `cargo test` command must pass `--no-fail-fast`")),
            "{label}: {problems:?}"
        );
    }

    // Missing cargo test in fast tier.
    let mut no_test = json_inventory();
    no_test["fast"]
        .as_array_mut()
        .unwrap()
        .retain(|item| item.as_str() != Some("test"));
    let dev = render_development(
        &tier_commands_from_value(&no_test, "full"),
        &tier_commands_from_value(&no_test, "fast"),
    );
    let problems = check_texts(&dev, &no_test.to_string());
    assert!(
        problems.iter().any(|problem| problem
            .contains("`fast` tier must contain exactly one `cargo test` command (found 0)")),
        "{problems:?}"
    );

    // Duplicate cargo test in full tier.
    let mut dup_test = json_inventory();
    dup_test["commands"]["test2"] = json!("cargo test --workspace --no-fail-fast");
    dup_test["full"]
        .as_array_mut()
        .unwrap()
        .push(json!("test2"));
    let dev = render_development(
        &tier_commands_from_value(&dup_test, "full"),
        &tier_commands_from_value(&dup_test, "fast"),
    );
    let problems = check_texts(&dev, &dup_test.to_string());
    assert!(
        problems.iter().any(|problem| problem
            .contains("`full` tier must contain exactly one `cargo test` command (found 2)")),
        "{problems:?}"
    );
}

#[test]
fn markdown_parser_ignores_fenced_headings_and_non_bash_fences_and_rejects_unclosed() {
    // A `## Run checks` inside a code block is not a heading.
    let fenced_only = "# Guide\n\n```markdown\n## Run checks\n```\n";
    let err = run_checks_blocks(fenced_only).unwrap_err();
    assert!(err.contains("has no `## Run checks` heading"), "{err}");

    // Non-bash fences under `## Run checks` are skipped; tilde `~~~bash` works.
    let mixed = "\
# Guide

```markdown
## Run checks
```

## Run checks

```text
not a bash command
```

~~~bash
echo full-one
echo full-two
~~~

```bash
echo fast-one
```
";
    let blocks = run_checks_blocks(mixed).unwrap();
    assert_eq!(
        blocks,
        [
            vec!["echo full-one".to_owned(), "echo full-two".to_owned()],
            vec!["echo fast-one".to_owned()],
        ]
    );

    // An unclosed fenced bash block under `## Run checks` is rejected.
    let unclosed = "# Guide\n\n## Run checks\n\n```bash\necho full-one\n";
    let err = run_checks_blocks(unclosed).unwrap_err();
    assert!(err.contains("is unclosed"), "{err}");
}

#[test]
fn fenced_block_boundaries_come_from_the_markdown_parser() {
    // Container prefixes are outside the code and its delimiters.
    for block in [
        "> ~~~bash\n> cargo test\n> ~~~",
        "   ```bash\r\n   cargo test\r\n   ````",
        "- ```bash\n  cargo test\n  ```",
    ] {
        let doc = format!("## Run checks\n\n{block}\n");
        assert_eq!(run_checks_blocks(&doc).unwrap(), [vec!["cargo test"]]);
    }
    for body in [
        "",
        "cargo test",
        "cargo test\n",
        "cargo test\n~~\n",
        "cargo test\n\n",
    ] {
        let doc = format!("## Run checks\n\n~~~bash\n{body}");
        assert!(run_checks_blocks(&doc).unwrap_err().contains("is unclosed"));
    }
}

#[test]
fn unclosed_indented_and_container_fences_at_eof_are_rejected() {
    for block in [
        "  ```bash\n  cargo test\n  ",
        "   ```bash\n   cargo test\n   ",
        "  ```bash\n  ",
        "```bash\ncargo test\n   ",
        "> ```bash\n> cargo test\n>",
        "> ~~~bash\n> cargo test\n>   ",
        "- ```bash\n  cargo test\n  ",
        "  ````bash\n  cargo test\n  ```\n  ",
    ] {
        let doc = format!("## Run checks\n\n{block}");
        let err = run_checks_blocks(&doc).unwrap_err();
        assert!(err.contains("is unclosed"), "{block:?}: {err}");
    }
    for block in [
        "  ```bash\n  cargo test\n  ```",
        "   ```bash\n   cargo test\n   ```  ",
        "> ```bash\n> cargo test\n> ```",
        "> ~~~bash\n> cargo test\n> ~~~~  ",
        "- ```bash\n  cargo test\n  ```",
        "  ````bash\n  cargo test\n  ````",
    ] {
        let doc = format!("## Run checks\n\n{block}");
        assert_eq!(
            run_checks_blocks(&doc).unwrap(),
            [vec!["cargo test"]],
            "{block:?}"
        );
    }
}

#[test]
fn invalid_or_incomplete_inventory_is_rejected() {
    let dev = committed(DEVELOPMENT);

    // Malformed JSON.
    let problems = check_texts(&dev, "{");
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(problems[0].contains("invalid JSON"), "{problems:?}");

    // Unknown top-level field rejected by `deny_unknown_fields`.
    let mut unknown_field = json_inventory();
    unknown_field["extra"] = json!(true);
    let problems = check_texts(&dev, &unknown_field.to_string());
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(problems[0].contains("invalid JSON"), "{problems:?}");

    // Unknown command key referenced by tier.
    let mut unknown_key = json_inventory();
    unknown_key["fast"]
        .as_array_mut()
        .unwrap()
        .push(json!("ghost"));
    let problems = check_texts(&dev, &unknown_key.to_string());
    assert!(
        problems
            .iter()
            .any(|problem| problem.contains("unknown command `ghost`")),
        "{problems:?}"
    );

    // Duplicate command in a tier.
    let mut duplicate = json_inventory();
    duplicate["fast"].as_array_mut().unwrap().push(json!("fmt"));
    let problems = check_texts(&dev, &duplicate.to_string());
    assert!(
        problems
            .iter()
            .any(|problem| problem.contains("repeats command `fmt`")),
        "{problems:?}"
    );
}

#[test]
fn tree_without_commands_skips_unless_it_is_this_repository() {
    let dir = psiv_testkit::scratch_dir("gate-docs");
    let skipped = gate_docs::report(&dir, false);
    assert!(skipped.problems.is_empty(), "{:?}", skipped.problems);
    assert_eq!(
        skipped.summary,
        [format!("gate docs: skipped (no {COMMANDS})")]
    );

    let required = gate_docs::report(&dir, true);
    assert!(
        required
            .problems
            .iter()
            .any(|problem| problem.starts_with(&format!("{COMMANDS}: cannot read"))),
        "{:?}",
        required.problems
    );
}
