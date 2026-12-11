# Working on PSIV

PSIV reconstructs the US retail game as a native Rust/Godot runtime. Match
cartridge behavior, document deliberate deviations, and keep the unmodified
game playable without an editor or agent service. The release bar and
platforms are in [the roadmap](docs/ROADMAP.md), the layers in
[the runtime design](docs/RUNTIME_DESIGN.md).

<!-- house:rules v1 begin. Copied from FieldmouseWorks/burrow house/rules.md, verbatim. Change it there, not here: burrow's house sync rewrites everything between these markers. -->
## House rules

Repo-specific sections add to these and win where they are more specific.

- Fix root causes, not symptoms: avoid shims, silent fallbacks, or untracked half-migrations, and delete replaced paths in the same change.
- Extend existing shared code and docs instead of duplicating them; link to a fact's single home rather than restating it.
- Prefer making mistakes impossible in code, types, tests, or checks over adding more prose rules.
- Report only checks you actually ran and their results; keep local and CI results separate. New checks should be proven to fail on the bug they target.
- Keep going on authorized work without re-asking for what was already asked.
- Never commit secrets, tokens, personal data, or anything listed under this file's `Private` section.
- Use `Closes #N` only when an issue is fully done; otherwise `Refs #N`.

Preferences enforced by CI's house check (if a PR needs an exception, CI will ask for the matching `Why ...:` line in the PR body):
- Rust by default for durable tools, scripts, and services unless the platform picks the language.
- Event-driven over timers/cron; keep code files modular (1,000 non-test lines backstop) and `AGENTS.md` concise as a map (100 own lines backstop).
- No model names in tracked files.

### Commits

Use `area: plain sentence` (lowercase after the colon, no trailing period, no `feat:`/`fix:`). PR titles use the same format. Keep the machine's git identity so commits stay verified.
<!-- house:rules end -->

## Start here

- **Setting up PSIV for a player?** [docs/PLAYING.md](docs/PLAYING.md#setting-up-with-an-ai-assistant) (download the release archive; don't build from source).
- **Filing a player bug report?** [docs/REPORTING.md](docs/REPORTING.md).
- **Contributing from a fork?** [CONTRIBUTING.md](CONTRIBUTING.md).

Key docs (read only what the task needs):
- [Feature map](docs/FEATURE_MAP.md): owning paths and focused tests per feature.
- [Documentation index](docs/README.md): subsystem docs and [rule owners](docs/README.md#rule-owners).
- [Agent workflow](docs/AGENT_WORKFLOW.md): record policy, authority, verification table, safe native runs.
- [Development guide](docs/DEVELOPMENT.md): toolchain, build/launch, gate, and heavy-run lock.

## Retail and layer boundaries

Keep each concern in the layer [RUNTIME_DESIGN.md](docs/RUNTIME_DESIGN.md#data-and-runtime-layers)
assigns it, never duplicated in Godot or test drivers. Preserve retail integer
widths, signedness, flag banks, ordering, and RNG semantics. Cite symbols or
offsets and record deliberate deviations in [the source notes](docs/source-notes/README.md).
Confirm US retail bytes rather than hack/fork rewrites (Grand Cross) or genre
assumptions.

## Protect local inputs and evidence

- The ROM, `reference/`, generated packs, saves, `settings.json`, and raw captures are local
  assets — honor [.gitignore](.gitignore) and never force-add them.
- Never run broad cleanup (`git clean -fdx`); ignored dirs hold checkpoint
  evidence. Remove only disposable outputs you created.
- Never overwrite a verified save or user settings: copy a save with `PSIV_SAVE_DIR`
  and isolate settings with `PSIV_SETTINGS`
  ([safe native runs](docs/AGENT_WORKFLOW.md#reproduce-without-damaging-a-save)).

## Verify the claim you intend to make

- State tests prove state; ordinary native input proves interaction; fresh-process
  CONTINUE proves persistence; visual parity requires inspected captures against
  the matching original state (naming frame/region and viewport).
- Keep local, browser, and hosted CI results distinct, and never alter evidence
  to make a check pass. See [verification](docs/AGENT_WORKFLOW.md#find-the-smallest-useful-verification).

## Private

The ROM and everything derived from it (retail `runtime-pack/`, extracted tables, graphics, text,
audio, oracle frames, raw visual/audio captures, fixture PNGs), `reference/`,
saves, and non-free third-party sources like `oracle/gpgx-src/`. Allowed in
Git: sanitized battle replay fixtures under `rust/psiv-core/src/battle/replay_fixtures/`
(observed work-RAM state, party snapshots, roll traces, hashes; no ROM tables, script
text, or art), the pure MIT zero-ROM starter pack under `packs/sandbox/` (`psiv-pack sandbox`),
and verbatim, hash-pinned upstream Nuked OPN2 sources (`ym3438.c`, `ym3438.h`, `LICENSE`,
`LGPL-2.1-or-later`) in the `nuked-opn2-sys` crate.

<!-- house:prs v1 begin. Copied from FieldmouseWorks/burrow house/prs.md, verbatim. Change it there, not here: burrow's house sync rewrites everything between these markers. -->
## Pull requests

- One task, one PR: finish the task and open one ready-for-review PR (never draft, no stacks). Pipeline or rule changes land in their own PR first.
- Leave merging to the steward (or `conaryd` where configured): once review is clean, all threads are resolved, and CI is green, it merges automatically. Answer every finding, push fixes or explain why not, and resolve the thread.
- Leave a red default branch to the steward unless the pipeline's stuck issue says its jobs gave up (then fix from `autoland/red-<commit>`).
<!-- house:prs end -->

PSIV's CI is the hosted `flake` check and the `gate` status, the full gate
the steward runs on the machine with the local inputs once reviews are clean
([gate and coverage](docs/DEVELOPMENT.md#gate-and-coverage)). Review bots never
see the local inputs or the cartridge-derived paths; an agent on that machine
judges a PR that changes those.

## Code Review Rules

For reviewers, the review bot included. Flag as P1:

- a change that makes a check pass without fixing the thing it checks
- tests or checks weakened, skipped or deleted to get green
- secrets, tokens or personal data in the diff or the logs it adds
- behavior changed beyond what the PR says it does
- cartridge content or private third-party source committed: ROM bytes, extracted
  art, sound, text or tables, saves or raw visual/audio captures, or a `.gitignore`
  entry for a local input loosened (sanitized battle replay fixtures under
  `rust/psiv-core/src/battle/replay_fixtures/` and verbatim, hash-pinned Nuked OPN2
  in `nuked-opn2-sys` are allowed; see [Private](#private))
- a game rule without its retail basis (a disassembly symbol or ROM offset), or
  a deliberate difference from the cartridge not recorded in
  [the source notes](docs/source-notes/README.md)
- retail integer widths, signedness, flag banks, ordering or RNG semantics
  changed without new evidence
- a rule duplicated in Godot or a test driver instead of the layer
  [RUNTIME_DESIGN.md](docs/RUNTIME_DESIGN.md#data-and-runtime-layers) assigns it
- evidence edited to pass: a capture, receipt, digest or a halt added to the
  resume manifest without its issue
- a native run that can write a save without its own `PSIV_SAVE_DIR`
