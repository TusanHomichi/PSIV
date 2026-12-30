# Agent workflow

[Project instructions](../AGENTS.md) · [Setup and checks](DEVELOPMENT.md) ·
[Roadmap](ROADMAP.md) · [Documentation index](README.md)

## Where work and its record live

Active work is tracked in GitHub issues (`v1.0-blocker`, `gameplay-fidelity`,
`presentation`, `tooling`, `post-release`). Commits, issues, and PR descriptions
are the record — keep task graphs, run logs, and status ledgers out of `docs/`
(`psiv-check docs` enforces this), and update docs only when the behavior,
commands, or retail findings they describe change.

## Authority, effort and continuation

- Assigned PSIV tasks include local edits, checks, committing, pushing a branch,
  and opening a ready PR; merging is the steward's ([AGENTS.md](../AGENTS.md#pull-requests)).
- Keep repairing failing checks in scope until they pass or you hit a concrete
  blocker (missing source/input, or an owner decision).
- Releases, deployment, asset distribution, and paid services beyond the
  steward's PR review bots require explicit owner approval.
- Never relax protected inputs ([AGENTS.md](../AGENTS.md#protect-local-inputs-and-evidence))
  or weaken a gate.

## Find the smallest useful verification

Run commands from the repository root; full commands and the heavy-run lock are
in [DEVELOPMENT.md](DEVELOPMENT.md#run-checks), and oracle lanes are in
[oracle/README.md](../oracle/README.md).

| Change | Start with | Extend when needed |
| --- | --- | --- |
| ROM decoding / pack | Relevant `psiv-pack` Rust tests (`--test sandbox` zero-ROM) | Full gate and Rust pack consumers if pack schema changes |
| Battle / field rules | Relevant `psiv-core` tests | Runtime integration, `psiv-runtime --test sandbox_pack`, original-game comparison, native input |
| Camp / persistence | Relevant `psiv-runtime/tests/` target | Ordinary input, SAVE, fresh process, CONTINUE |
| Bevy UI / scenes | Build `bevy/`, shell unit modules (`psiv-shell`: `settings_store::`, `options_model::`, `pause_model::`, `mod_ui::`, `install::`, `save_dir::`), run affected interaction | Inspected original/native captures (name viewport and region) |
| Sound | Relevant `psiv-sound` tests (`AudioMix`, `playback::`) | Register/timing and playback checks |
| Documentation | `cargo run --manifest-path rust/Cargo.toml -p psiv-check -- docs` and `git diff --check` | `psiv-pack mod schema docs/schemas --check` and code tests if source also changes |

```bash
cargo test --manifest-path rust/Cargo.toml -p psiv-pack --lib rom::
cargo test --manifest-path rust/Cargo.toml -p psiv-runtime --lib suites::camp_order::
```

Run the cheapest check that proves your change while iterating, then the
required gate before opening the PR. Keep local evidence paths repo-relative in
the PR description and note when local-only checks could not run in a fresh
checkout.

## Reproduce without damaging a save

- Keep saves and settings isolated per host (see
  [Bevy development host](DEVELOPMENT.md#bevy-development-host)):
  - `psiv-bevy`: copy any source save into a separate run directory and pass
    `PSIV_SAVE_DIR` or `--save-dir`, and isolate preferences with
    `PSIV_SETTINGS` or `--settings`.
  - `psiv-bevy-window`: ignores `PSIV_SAVE_DIR` and `PSIV_SETTINGS`; requires
    a fresh `--scratch` directory (with optional `--seed-slot-0` and
    `--settings`).
  - Automated headless hosts: `psiv-bevy-capture` and `psiv-bevy-tape` require
    an empty private `PSIV_SAVE_DIR` and reject `PSIV_SETTINGS`;
    `psiv-bevy-preview` requires a fresh non-existent `--scratch` directory
    outside `--pack` and has no settings flag. Use a separate output directory
    under `build/`.
- Inspect a driver's config and stop conditions before launch and note any
  fixture injection explicitly.
- Build and run the Bevy host from its own binary copy under a run root when
  running automated checks; never overwrite a running executable in place.
- Keep failed run logs and state separate from verified saves, and never patch
  party resources/flags mid-run and call it ordinary play.

## The codebase is memory

Keep one owning module or API per concern in the layer
[RUNTIME_DESIGN.md](RUNTIME_DESIGN.md) assigns it. Don't leave duplicate code
paths or comments justifying deviations — record known gaps as GitHub issues
and deliberate retail differences in [source notes](source-notes/README.md).
When a bug class can recur, prefer making it unrepresentable in types or caught
by a lint/guard test over adding prose rules.
