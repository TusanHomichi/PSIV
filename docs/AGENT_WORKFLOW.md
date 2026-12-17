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
| Godot UI / scenes | Build extension, shell unit modules (`psiv-shell`: `settings_store::`, `options_model::`, `pause_model::`, `mod_ui::`, `install::`, `save_dir::`; `psiv-godot`: `viewport::`, `post_process::`, `audio::`, `input_remap::`), run affected interaction | Inspected original/native captures (name viewport and region) |
| Sound | Relevant `psiv-sound` tests (`AudioMix`, `playback::`), `psiv-godot --lib audio::` | Register/timing and playback checks |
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

- Copy the source save to a separate run directory and set `PSIV_SAVE_DIR` to
  it (the extension refuses `--script` runs without `PSIV_SAVE_DIR` so drivers
  cannot touch `saves/`). Isolate user preferences with `PSIV_SETTINGS` (scripted
  `--script` and capture runs stay automatically verification-neutral unless
  `PSIV_SETTINGS` is explicitly set). Use a separate output directory under `build/`.
- Inspect a driver's config and stop conditions before launch and note any
  fixture injection explicitly.
- Rebuilding the GDExtension during a Godot run is safe via `cargo` (mold
  writes a new inode), and repository tools run from a run root with their own
  library copy; never copy over a mapped library in place.
- Keep failed run logs and state separate from verified saves, and never patch
  party resources/flags mid-run and call it ordinary play.

## The codebase is memory

Keep one owning module or API per concern in the layer
[RUNTIME_DESIGN.md](RUNTIME_DESIGN.md) assigns it. Don't leave duplicate code
paths or comments justifying deviations — record known gaps as GitHub issues
and deliberate retail differences in [source notes](source-notes/README.md).
When a bug class can recur, prefer making it unrepresentable in types or caught
by a lint/guard test over adding prose rules.
