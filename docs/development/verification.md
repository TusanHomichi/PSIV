# Verification, gate coverage, and checks

[Build, run and verify](../DEVELOPMENT.md) · [Documentation index](../README.md)

Deep-dive documentation for the check helpers, pack input audit, hosted CI vs
steward gate coverage, float guard, candidate verification, flaky-test handling,
and native comparison rules referenced from
[DEVELOPMENT.md](../DEVELOPMENT.md#run-checks).

## Rust helper provisioning

Before either gate tier starts Python workers, the suite resolves
`psiv-gate` and asks its [helpers command](../../rust/psiv-gate/src/helpers.rs)
for `psiv-native-verify`, `psiv-scene-loads` and `psiv-oracle` together.
Every worker receives the same three paths. An explicit executable in
`PSIV_NATIVE_VERIFY_BINARY`, `PSIV_SCENE_LOADS_BINARY` or `PSIV_ORACLE_BINARY`
supplies that product. An empty or unusable override is an error. When all
requested helpers are supplied, the [Python client](../../tools/rust_helper.py)
validates them directly, so a packaged launcher needs no checkout or Cargo.
The suite still needs the gate itself for its other commands.

The verifier reports SHA-256 digests of the production files in
[its manifest](../../rust/psiv-native-verify/build-inputs.txt), including linked
workspace modules and embedded inputs. The gate audits that list against the
Cargo dependency and Rust module graphs. A matching local verifier can be
used inside a Python or Godot reservation. Read-only validation uses
`helpers --check` and requires an explicit `PSIV_GATE_BINARY` or the current
gate prepared in the same process. It never bootstraps Cargo or takes a
build reservation.

If a build is needed, the gate acquires or inherits a build reservation,
then locks the `.helpers` file beside the resolved heavy lock. Even siblings
inside one exclusive gate must serialize cleanup, compilation and the final
identity check. The winner rechecks for a verifier a peer may have published
while it waited and asks Cargo once for the remaining products. Cargo checks
freshness for the two other helpers. Products
go under `rust-helpers/` in the Cargo target directory, leaving the workspace
test binaries and lock available to the Rust lane. A verifier build starts
with empty intermediate directories so a retained dependency with a newer
timestamp cannot supply stale code under the current digests. The built
verifier must pass the same identity check before the gate returns its path.

## Python suite inputs and Linux pack input audit

The complete Python suite reads the ROM from a fixed place: put the supported
image at the repository root as `Phantasy Star IV (USA).md` (a copy or a
symbolic link; Git ignores it), and prepare the disassembly and the full pack.
The ignored indexed PNGs under `oracle/fixtures/battle_animation_art/` (184,
rendered from the captures `oracle/fixtures/battle_animation_remainder.json`
names) are oracle evidence only: no pack input reads them, and the one test that
compares them skips without them. Do not commit the ROM-derived PNGs.

The Rust integration test `rust/psiv-pack/tests/inputs.rs` builds the actual CLI
in release from the tracked tree (including unignored candidate files) and runs
it in a copy of that tree plus the verified ROM. On Linux it requires `strace`
and `rustc`, traces all builder threads, and rejects undeclared file reads and
metadata probes, including missing paths and symlinks escaping the output.
Output symlink targets are dependencies: the audit records existing links before
execution and new links at their creation, so deletion or directory renaming
cannot hide one. External targets are rejected even if unused or dangling.
Output accesses and link targets containing parent traversal (`..`) are
rejected, even when they happen to stay inside output; the guard never cancels
`..` before following a symlink. Exact loader and std runtime paths come from a
separate std-only probe, not from the builder; the two additional
thread/allocator metadata files are `/sys/devices/system/cpu/online` and
`/proc/sys/vm/overcommit_memory`. It recompiles the CLI with injected reads to
prove rejection. Other hosts explicitly skip this Linux audit; a missing tracer
on Linux fails. Only an absent ROM skips: an unreadable, wrong, or truncated
image fails. Each run writes under its own `build/pack-inputs-<pid>/`: the
traces, both binaries (`psiv-pack` and `psiv-pack-injected`), and the traced
tree, with the injected `rust/psiv-pack/src/main.rs` in place. A failed run
keeps that directory as evidence and prints where; a passing run removes it
as its last step (`psiv_testkit::EvidenceDir`), unlinking its output symlinks
without following them. A directory already at that path, an earlier run's
under a reused process id, fails the run and is left alone. Both builds run
in one build tree, `build/pack-inputs-target/tree/`, inside the release
target, both shared with every other run and never removed by one.
`sync_tree` (in `rust/psiv-pack/tests/support/input_audit.rs`) mirrors the
repository's files
into it by content: an unchanged file keeps its modification time, so crates.io
dependencies and unchanged crates stay built; a file that differs, the previous
run's injected `main.rs` included, is rewritten newer than any build, so its
crate rebuilds; anything else is removed, and the ignored ROM never enters it. A
run holds `build/pack-inputs-target.lock` from its sync until its second build
is copied into its own directory, and it traces, and allows, only those copies,
never the shared target. Run it with the `build` heavy-lock class:

```bash
python3 tools/heavy_lock.py run --class build -- cargo test --manifest-path rust/Cargo.toml -p psiv-pack --test inputs -- --nocapture
```

## Repository checks and test runtime

The repository checks need no local inputs. `psiv-check all` (the
`rust/psiv-check` crate) runs the documentation check — links, anchors, command
paths, `yaml` blocks, the code paths each source file names, `flake.nix`'s
`packTests` entries against the Rust functions that exist, the
[feature map](../FEATURE_MAP.md) with the guides' serial form
(`rust/psiv-check/src/feature_map/`), and the Godot download pins against
`.godot-version` and `flake.nix` (`rust/psiv-check/src/godot_pins.rs`) — the
[file-size rule](../DEVELOPMENT.md#file-size), and the float guard. With the
disassembly present the documentation check also reads every `ps4.asm:N`
citation against it (`rust/psiv-check/src/citations/`) and prints
`citations: skipped` without it. With the runtime pack present it fails a file
that copies the pack's battle tables (`rust/psiv-check/src/rom_tables.rs`,
[#149](https://github.com/TusanHomichi/PSIV/issues/149)), and says its record
scan was skipped without one. With the ROM present it runs the
[event census](../scenes/EVENT_COVERAGE.md) (`rust/psiv-check/src/event_census/`)
against the compiled scene registry, and without it checks only the census's
generated issue and ceiling block and counts. Each part also runs alone, as
`cargo run --manifest-path rust/Cargo.toml -p psiv-check -- docs` (or `paths`,
`feature-map`, `godot-pins`, `event-census`, `citations`, `rom-tables`, `size`,
`float`). Use `--disasm`, `--rom` (`event-census` only) and `--pack` (or
`PSIV_RUNTIME_PACK`) for inputs kept elsewhere. The census command requires
files named explicitly with `--rom` or `--disasm`. The gate builds it in a
target directory of its own, so it never waits on the workspace build. The
battle replay tests read their records from the same pack and skip without it.

`tools/py_suite.py` runs the Python suite: the modules
`python3 -m unittest discover -s tests` finds, one module per task, on
min(cores, 4) fresh worker processes (`PYTHON_MEASURED_WORKERS`), slowest first,
and it prints unittest's own report summed over every module: each failure's
block, `Ran N tests`, and `OK` or `FAILED (...)`. A failure, a module that
cannot be imported, and a worker that dies each fail the step; a dead worker's
unfinished modules are named. A worker reuses one-time research fixtures within
its process. The worker cap is the measured configuration in
[the table](../DEVELOPMENT.md#heavy-run-lock); the full suite runs all remaining
research and repository-tool modules. A test that fails only beside another
module is a defect to fix, as in the Rust suites.

The gate runs every command with `CARGO_BUILD_JOBS` and `RUST_TEST_THREADS` set
to the cores available, capped at 8 (`GATE_MEASURED_PARALLELISM` in
`tools/gate.py`), and its receipt records both. Eight is the configuration
measured to fit the 13.5 GB host's budget of 16 units (8,192 MB): its largest
peak, a cold `cargo test --workspace --no-run` at 8 jobs (4,979 MB tree RSS on
the 8-core host, [the table](../DEVELOPMENT.md#heavy-run-lock)), leaves 39% of
it free, above the sizing rule's 15%, and the built suite peaks at 364 MB on 8
threads. Cargo's own defaults grow with the core count and that budget does not,
so raising the cap takes a new measurement at the higher count. To repeat the
gate's cargo steps by hand, set the same two variables.

Tests in one binary run on parallel threads, and test processes share the system
temp directory, so a test's scratch directory comes from
`psiv_testkit::scratch_dir` ([`rust/psiv-testkit/`](../../rust/psiv-testkit/)):
a fresh directory keyed by label, process, and call, removed when its guard
drops. `rust/clippy.toml` bans `std::env::temp_dir` everywhere else
(`disallowed-methods`), so a hand-named path fails Clippy.

`rust/Cargo.toml`'s `[profile.test]` builds tests at `opt-level = 1` with
overflow checks and debug assertions kept on. `psiv-core/tests/build_profile.rs`
exercises both checks at runtime. `psiv-check/tests/build_profiles.rs` requires
both settings in dev and test and rejects any profile or package override that
disables either. The dev profile builds the extension that certify and the
native drivers load. Both profiles default to `opt-level = 1` and set
`opt-level = 0` for `godot-core` and `godot-ffi` so they can share dependency
builds. The built workspace suite took
47 s on 8 threads against 133 s on one (2026-10-18, mean clock 2.7 and 2.5 GHz);
cargo runs its 57 test binaries one after another, and the `psiv-runtime` unit
tests (16 s) and `psiv-campaign`'s `validator` (11 s) are most of what is left.
After touching `psiv-core`, the two cargo steps took 76 s together against 182 s
at one job and one thread. Tests requiring local assets may fail or explicitly
skip when their fixtures are absent; report that distinction with the result.

`py_suite.py --fast` is the full gate's Python suite minus the modules in
`SLOW_PYTHON_MODULES` (`tools/py_suite.py`), which lists each one with its
measured seconds. A new test module joins the fast tier unless it is added
there. The fast tier is a commit check, not a gate result: integration still
needs the full gate. It took 160 s on a warm target and 189 s after touching
`psiv-core`, against 254 s and 291 s at one job and one thread (2026-10-18,
receipts `20261018T090024Z` and `20261018T085042Z`). Its Python step then took
154 s in one process and takes 56 s on 4 workers, with the same tests (the
gate's own step on 2026-10-20 ran 1,593 in 80.954 s at 2,420 MHz and load 7.67;
the merged head after #175/#176 ran 1,645 in 72.1 s at 2,649 MHz; 56 s is the
isolated warm measurement).

## Hosted CI, steward gate, and candidate verification

Hosted CI (`.github/workflows/flake.yml`) runs `nix flake check` on every pull
request and push to `main`: the part of the gate that needs no local input, in
the Nix sandbox from the tracked tree alone. That is `psiv-check docs`
(citations, the table comparison and the event census's coverage skipped), `psiv-check size`,
`psiv-check float`, `cargo fmt --check`, strict Clippy, and the Rust workspace
tests except those that load `runtime-pack` (listed by name in `packTests` in
`flake.nix`), the gate and lock launcher tests (`tests/test_gate*.py`
and `tests/test_heavy_lock*.py` run once each), the battle fixture extractor's
tests (every
`tests/test_oracle_battle_fixture*.py`: fake logs and the tracked fixtures), the
certify pair table's tests (every `tests/test_certify*.py`: the tracked recipes
and tapes), `godot-gl` (the shell's Godot opening both a software OpenGL/GLX
context and a software OpenGL ES/EGL context under the shell's Xvfb, so a
nixpkgs bump that breaks either display path fails at its PR:
[#538](https://github.com/TusanHomichi/PSIV/issues/538),
[#770](https://github.com/TusanHomichi/PSIV/issues/770)), `cargo deny check
licenses sources` against [`rust/deny.toml`](../../rust/deny.toml)'s licence and
source allowlist, plus ruff's syntax and undefined-name rules over the Python.
The Rust build fetches no third-party C: the YM2612 uses the pinned
[`opn2`](https://github.com/TusanHomichi/opn2) crate. The rest of the Python
suite, much of which reads the ROM, the disassembly, and the pack, does not run
there, so a test in it cannot show it fails on a PR's base (the negative check);
no ROM or derived asset reaches the runner. When the pack builder changes,
hosted CI also runs its portability tests (the atomic swap and the text-file
census) on Windows and macOS (`.github/workflows/platforms.yml`), since players
build the pack there. Changes to the Bevy preview or its local dependencies
run the preview workspace's ROM-free tests on those two systems
(`.github/workflows/bevy-platforms.yml`). The sandbox replay test loads a
checkpoint in a fresh process, takes one step and compares the resulting
slot byte for byte with the campaign replay of the same inputs. The sound
test checks the driver's sample clock across audio buffer boundaries using
a synthetic tone and needs no audio device. GPU and window checks also run
on Linux with lavapipe and Xvfb. The release workflow (`.github/workflows/release.yml`)
builds and first-run smoke-tests release archives on Linux, Windows, and macOS
([#117](https://github.com/TusanHomichi/PSIV/issues/117)). Hosted CI also holds
each pull request to the house rules a machine can read, its title and body
included (`.github/workflows/house.yml`).

On a pull request, the `gate` commit status adds the rest: once the review bots
are clean on a head, the steward runs main's `tools/pr_gate.py` on the machine
that holds the local inputs, which runs the full gate,
`python3 tools/gate.py --wait`, on that commit, and judges the receipt it wrote.
A head that doesn't have main yet is first merged with main there, in a merge
commit the gate's worktree keeps and nobody pushes, so the gate proves the pull
request as it would land and main's tools never meet an older tree; one that
doesn't merge cleanly fails before anything runs; the steward posts the summary
it gives (each command's exit, time, and test counts) and merges only once it is
green. It runs in the one worktree the steward keeps for gates, under that
worktree's lock: pinned main's `psiv-gate worktree` (built from the repository's
Git object database via `nix build` with restricted flake evaluation into an
isolated `--out-link` GC root kept alive for the scope, ignoring inherited
`PSIV_*_BINARY` overrides) moves it to that commit with
every untracked and ignored file gone but `rust/target`, so the gate's Rust
build usually starts warm. This is a cache for reviewed heads on one trusted
machine. The helper discards it if it exceeds the size limit, contains a link
or special file, or holds an artifact newer than the start of checkout.
The same pinned helper runs `psiv-gate local-inputs link` to prepare local inputs
([worktree local-input cache](toolchains.md#worktree-local-input-cache)).
The candidate gate runs with inherited `PSIV_*_BINARY` overrides scrubbed so it
always builds and exercises its own helpers.
Each of those steps runs in a systemd scope of the user's manager named for the
worktree, so nothing it starts outlives the lock, and running it by hand needs a
user manager too (a desktop session has one). Moving one worktree keeps cargo's
file-time freshness sound, which a target dir shared between worktrees does not
(the tool's docstring says why). A gate missing an input is partial, and a
partial gate is recorded as a failure: green takes the full tier, on a clean
tree, with every command exiting 0 and no input missing.

To build just the gate executable from a trusted checkout, use
`nix build --no-link --print-out-paths .#psiv-gate`. The output contains
`bin/psiv-gate`, the same executable used by the gate, platform and
certification test sandboxes. The development shell leaves
`PSIV_GATE_BINARY` unset so local changes still reach the gate.

On Linux, `python3 tools/gate.py` replaces itself with `psiv-gate gate`
and forwards its arguments. The runner reads the plan from its compiled
`rust/psiv-gate/commands.json`. To inspect the command list on a cold
checkout without Rust installed, use `--list` or `--fast --list`. With no
configured runner, the launcher reads that same file directly and handles
help and argument errors before invoking Cargo.

For a run, `tools/gate_binary.py` uses the packaged `PSIV_GATE_BINARY` in
Nix tests. Otherwise it asks Cargo to check or build just `psiv-gate` with
`--locked -j1` in the worktree's `rust/target/psiv-gate`, independent of
the caller's target directory. An unavailable Cargo or a failed build
with a missing compiler exits 126. A stopped bootstrap reaps detached
compiler processes. The launcher blocks stop signals across exec until
the Rust runner has installed its own handlers.

`rust/psiv-gate/src/gate.rs` validates the plan, probes the toolchain
(exit 126 if missing), then takes the [locks](heavy-lock.md) in order,
gate first and exclusive heavy second. Refusal exits 2. A nested run
must have an ancestor holding the heavy file exclusively and can only take
the gate lock immediately. Waiting would invert the lock order. The full
gate queues ahead of ordinary priority jobs. The fast tier queues at the
normal rank unless explicitly prioritized.

Once admitted, the same process reads the Git identity and chooses the receipt
directory. Lane commands inherit the reservation markers and the runner path
in `PSIV_GATE_BINARY`. Descriptors above standard error close on exec,
including those inherited from the caller.

In `rust/psiv-gate/src/gate/`, `lanes.rs` runs each command through
`bash -c`, samples clocks and load, and logs both streams. `counts.rs` reads
the test summaries. A command failure leaves all later commands scheduled
and sets the verdict to 1. On a driver error or TERM, INT or HUP,
`supervise.rs` stops and reaps descendants across process groups and sessions
before releasing the locks. A stopped run exits 128 plus the first signal
without a receipt. The runner stages the receipt privately and publishes it
after the final progress write and cleanup both finish.

`tests/test_gate.py`, `tests/test_gate_lanes.py` and `tests/test_gate_binary.py`
exercise the launcher, cold start and handoff. The Rust suites
`rust/psiv-gate/tests/lock_cli/` and `rust/psiv-gate/tests/lock_grants/`
exercise the queue, reservations and descriptor transfer across processes.
`rust/psiv-gate/tests/gate_cli/` covers preflight, admission, signals and
Git identity. The Rust unit tests cover lane validation, sampling and counts.
`rust/psiv-gate/tests/gate.rs` runs the gate against stand-in commands for
concurrent execution, receipt and log contents, failures and descendant
lifetimes.

The full gate (`python3 tools/gate.py`) runs its six commands in three lanes
side by side (`GATE_LANES`), each running its commands one at a time in order:
cargo test and clippy in one, the Python checks and the repository checks in
another, and cargo fmt followed by certify in the third. Certify builds the
Bevy `psiv-bevy-capture` host in its own target directory (or, with `--backend godot`, the Godot
extension in `rust/target`) under the extension lock class; the
test lane never waits back, so the lanes cannot deadlock and the run takes its
longest lane rather than the sum of all six. The fast tier is one lane.

It writes one log per command plus `receipt.json` under
`build/gate/<UTC stamp>-<short sha>/` (or the directory `PSIV_GATE_RECEIPT`
names, which is how `tools/pr_gate.py` reads its own run's receipt and no
other): the candidate SHA, whether the tree was dirty and its
`git status --porcelain` paths, which inputs were missing (`missing_inputs`, of
the ROM, the disassembly, and the pack: `GATE_INPUTS` in `rust/psiv-gate/src/gate.rs`), the
cores it could use (`cpu_count`), the `cargo_build_jobs` and
`rust_test_threads` it set, its lanes (`lanes`, each a list of command indices),
its length from start to end (`duration_s`), and each command's string, lane,
UTC start and end, duration, exit code, CPU clock and highest 1-minute load
average while it ran (`cpu_mhz` and `load_1m_max`, sampled every second; the
heavy lock does not exclude unlocked headless runs, so a slow step is read
beside its load), log path, and parsed counts. Report a gate result from that
receipt, not from a retyped summary. To reclaim disk space from old timestamped
receipt directories under `build/gate/` and `build/certify/` without touching
`latest`, `accepted-*`, symlink targets, or cached oracle frames, run:

```bash
cargo run --manifest-path rust/Cargo.toml -p psiv-release -- prune-receipts --dry-run
```

A shell without the toolchain the commands need
([current environment](../DEVELOPMENT.md#current-environment)) gets exit 126,
nothing run, naming what is missing: the machine failing, not the commit, which
`tools/pr_gate.py` passes through for its runner to try again. The gate refuses
to start (exit 2, nothing run) while another gate holds the gate lock; `--wait`
waits for the running gate instead of refusing, naming its holder once, and
`--list` prints the commands without running them. The gate takes the gate lock
and then the [heavy-run lock](../DEVELOPMENT.md#heavy-run-lock) itself, in the
exclusive class for the whole run (its receipt names the class); both are one
file each for the whole repository, under the main checkout's `build/`
(`build/gate/.lock` and `build/continuation-heavy.lock`).

The gate's last step is presentation certification,
`tools/certify.py [--jobs N]`, which defaults to the Bevy live-planes capture
host over software Vulkan (Lavapipe) and requires the local oracle frames; the
Bevy build/runtime libraries and ICD come from the dev shell, which is why the
step enters it. Pairs and doctrine are in
[scene presentation](../scenes/SCENE_PRESENTATION.md). `--backend godot` keeps
the legacy Godot/Xvfb capture available until Slice 12 retires it.
The gate runs it with four capture workers (`--jobs 4`, `PSIV_GODOT_SLOTS=4`)
because it holds the machine exclusively; the capture-worker slot class is
still named `godot` even for Bevy. Every pull request's gate runs every
pair, so a pair that drifts fails that merge rather than the next person to run
certify ([#269](https://github.com/TusanHomichi/PSIV/issues/269)). Run it alone
for any change to presentation paths while iterating, and report that apart
from the gate.

The launcher runs `psiv-native-verify certify`. For a direct run on Linux,
[build the verifier under the build lock](../DEVELOPMENT.md#memory-verdict-prerequisite)
and run `rust/target/debug/psiv-native-verify certify --jobs 4` in the
dev shell with `PSIV_GODOT_SLOTS=4`. By default it resolves and, unless
`--no-build` is passed, builds `bevy/Cargo.toml`'s `psiv-bevy-capture` (under
`PSIV_BEVY_TARGET_DIR`, `CARGO_TARGET_DIR`, or `<root>/bevy/target`) before
handing off to the Godot capture-slot lock; `--bevy-host` or `PSIV_BEVY_HOST`
uses an explicit prebuilt host and skips that Cargo build. An explicit
`--backend godot` instead verifies and builds the extension prerequisites and
hands off under the same lock class. The runner uses the linked reservation
code unless an explicit gate helper is selected. Each run needs a fresh output
directory. To compare two runs, check the candidate, pack and host/library
hashes, then each pair's capture and oracle hashes, region, metric, exit status
and verdict. The two runs have separate timestamps, elapsed times and output
paths.

### Compare Bevy captures

Bevy is the default certified presentation backend. On Linux with the
[Bevy development host](../DEVELOPMENT.md#bevy-development-host) dependencies
from `nix develop`, `tools/certify.py` builds `psiv-bevy-capture` and runs the
whole 62-pair plan itself; for a direct verifier run with prebuilt binaries:

```bash
rust/target/debug/psiv-native-verify certify --no-oracle-regen
# Or override the host explicitly:
rust/target/debug/psiv-native-verify certify \
  --bevy-host "$PWD/bevy/target/debug/psiv-bevy-capture" --no-oracle-regen
```

The verifier uses the checkout's `runtime-pack` and reserves one `godot`
slot per worker. It creates private saves for each group and launches
the host directly, without Godot or Xvfb. Use `--only title` for one
comparison. Omit `--no-oracle-regen` to allow regeneration from the
existing recipes. Explicit `--backend godot` uses the legacy Godot/Xvfb
backend with the same pairs, regions and pins.

Check `certify.json` for the host and pack manifest digests, the adapter
reported by each group and each capture's RGB digest. The verifier checks
the schedule, host receipt, PNGs and state files again after the capture
processes exit. Shots at the same tick must agree on pixels and state.
Use a fresh directory for each run. Keep the Godot gate result alongside
this separate development check.

### Verify Bevy replay

On Linux, build the verifier and the replay host from the same
checkout. This example uses the [sandbox tape](../DEVELOPMENT.md#replay-a-tape-without-a-display)
and a new output directory. It needs no retail files, display or editor.

```bash
python3 tools/heavy_lock.py run --class build -- \
  cargo build --locked --manifest-path rust/Cargo.toml -p psiv-native-verify
python3 tools/heavy_lock.py run --class build -- \
  cargo build --locked --manifest-path bevy/Cargo.toml --bin psiv-bevy-tape
scratch=$(mktemp -d)
printf 'psiv-tape 1\nstart new-game\nframes 24\npads\n00 24\n' > "$scratch/idle.tape"
printf '[{"label":"settled","frame":24}]\n' > "$scratch/observe.json"
rust/target/debug/psiv-native-verify tape --backend bevy \
  --bevy-host "$PWD/bevy/target/debug/psiv-bevy-tape" --pack "$PWD/packs/sandbox" \
  --tape "$scratch/idle.tape" --observations "$scratch/observe.json" \
  --out "$scratch/replay"
```

The verifier reserves one `godot` slot, launches the host directly and
waits for its descendants to exit. It compares `native/native.json` with the
encoded input, requested prefix, title handoff and endpoint. It also checks
each checkpoint against the expected save bytes and the final snapshot
against `--expect-save`. To prove an ordinary camp SAVE, use
`--expect-written-save`. That requires an acknowledgement and a matching
live save in slot 1. A later snapshot may differ from that save.

Keep `receipt.json` with `request.json`, `host.log` and the `native` and
`saves` directories. The receipt records the host, verifier, source and pack
identities, the files checked and any errors. A requested input drop is
a negative control and can never certify a run.

For a rendered observation, add `"capture":true` to the request above,
use [software Vulkan](#compare-bevy-captures) and choose a fresh output
directory. The verifier derives each PNG path from its label under
`native/observations/`, checks the file hash, decodes the native 320×224
RGB24 pixels and compares their hash with the recorded readback. The
`evidence.graphics` block covers the adapter, capture paths, completed
ticks and readback count. Labels on the same tick must share identical
pixels. A state-only run has no graphics block or screenshot directory.
The [campaign presentation checks](../campaign/CAMPAIGN_RUNNER.md#compare-the-campaign-presentations)
use those verified images to check the BioPlant alarm and Zema sequence.

The default Godot backend handles the final `--render-capture` viewport,
memory samples, extension mapping and leak checks.
For continuous chapter checks and separate fresh-process CONTINUE probes,
see [Replay a campaign with Bevy](../campaign/CAMPAIGN_RUNNER.md#replay-a-campaign-with-bevy).

### Integration candidate

An integration candidate is verified as a whole by `psiv-check candidate` on a
clean tree. Bootstrap `psiv-check` into an isolated target directory under the
`build` heavy lock, then run `psiv-check candidate` without an enclosing lock.
The command checks for a parent holding a raw `flock(1)` and validates
explicit executable overrides before creating the run directory. Only the
release build runs under a build reservation. The native and gate steps
acquire their own reservations. Set `PSIV_HEAVY_LOCK` to select a lock path.

```bash
python3 tools/heavy_lock.py run --class build -- \
  cargo build --manifest-path rust/Cargo.toml --target-dir build/candidate-check -p psiv-check
build/candidate-check/debug/psiv-check candidate --expect-digest <hex> --expect-chapters <n>
```

It runs six steps in order:
1. the release build of `psiv-campaign` (plus `psiv-native-verify` and
   `psiv-gate` unless overridden via `PSIV_NATIVE_VERIFY_BINARY` or
   `PSIV_GATE_BINARY`) in `CARGO_TARGET_DIR` (default `rust/target`) under the
   in-process `build` heavy lock;
2. the release campaign route against the expected digest and chapter count;
3. the resume check, `psiv-campaign resume-check --run <that run>`, which
   resumes the route from every chapter save and fails on any halt
   `rust/psiv-campaign/routes/resume_manifest.json` does not list (each entry an
   issue link and a date) and on a listed halt that no longer occurs
   ([the rule](../campaign/CAMPAIGN_RUNNER.md#the-runner); its headless resumes
   run in parallel and take no lock);
4. the closed-issue deferral check,
   `psiv-check issues --cache <receipt dir>/issue-states.json` (run via the
   current `psiv-check` executable), which asks `gh` for the issue states in
   one cached call and fails on a statement that still defers to a closed issue
   (an `until #N` or `tracked in #N` sentence); a history mention
   (`fixed in #N`, `PR #N merged`) carries no deferral phrase and is not
   reported, and without `gh` it reports skipped rather than passed;
5. `psiv-native-verify flash-attack` (#92, #214), which takes its own
   locks through the linked gate by default. An explicit `PSIV_GATE_BINARY`
   selects the external gate for this step too.
6. `psiv-gate gate --wait`, including certification.

The build runs with `--locked`. It reserves a fresh `psiv-candidate/<run>/`
directory under `CARGO_TARGET_DIR` (default `rust/target`) for both Cargo’s
`--target-dir` and `CARGO_BUILD_BUILD_DIR`. This keeps another worktree’s
release tools and intermediate objects out of the candidate, even when
restored source files have older timestamps than those objects. Cargo must
report the expected executable for every requested package from that
package’s workspace manifest. If the build fails or reports another path,
the candidate records unavailable tools and continues with independent
checks. A stale release executable cannot stand in for the missing build.
Each invocation writes one receipt under `build/candidate/`.

A route change that moves a halt changes the manifest in the same commit:
`psiv-campaign resume-check --evaluate <check dir>` re-judges a finished
check against an edited manifest without running it again. Reporting a gate
result means those commands, at the gate's jobs and threads; a subset, another
`CARGO_BUILD_JOBS` or test-thread count, or a per-crate run is a focused check
and is reported as one.

## Float source guard

`psiv-check float` (run by `psiv-check all` in the gate and by the flake's
`float` check) rejects float types and literals throughout `psiv-core`,
`psiv-data`, and `psiv-runtime`, including test bodies and Rustdoc examples
that Clippy does not lint. Documentation comments and literal doc attributes
use the same Rust token boundaries as code. CommonMark fenced and indented
examples are scanned independently. Literal docs in `cfg_attr` are checked as
alternatives, including their absence, so a conditional fence cannot hide
another branch. Equal predicates select their fragments together. The check
fails if an item exceeds 256 alternatives.
Within macro token trees, write chained tuple fields as `(pair.0).1` because
the token `0.1` could match a floating literal in a macro matcher.
There are no allowed float sites. The guard ignores strings and
non-code comments. It does not infer types or inspect external macro expansions
or examples included from other files.

Run the guard and its Rust tests under the build reservation. The tests
include a comparison with the pinned Rustdoc in
`rust/psiv-check/tests/float_guard_rustdoc_info.rs`.

```bash
cargo run --manifest-path rust/Cargo.toml -p psiv-check -- float
cargo test --manifest-path rust/Cargo.toml -p psiv-check --test float_guard --test float_guard_doc_edges --test float_guard_rustdoc_info
```

## What the gate does not cover and promotion rule

The gate does not cover:

- tests skipped for a missing ROM, disassembly, or full pack: a checkout without
  them yields a partial gate, and the receipt's `missing_inputs` says which;
- native Godot drivers (`tools/native/native_*.gd`,
  `tools/native/verify_native_*.py`, `psiv-native-verify ending`, `psiv-native-verify tape` via `tools/verify_native_tape.py`,
  `psiv-native-verify route` via `tools/verify_native_route.py`) and anything visual: their ledgers own those
  runs;
- cartridge comparisons: `./oracle/verify.sh` (fast) and `--full` are separate
  lanes, described in the [oracle guide](../../oracle/README.md).

Verify through repository entry points: these commands, the oracle lanes, the
native drivers, and their verifiers. A check needed a second time is promoted
into the repository (a script under `tools/` or `oracle/`, or a test in `tests/`
or a crate's `tests/`), with a negative control that proves it can fail and a
line in this guide or the owning ledger. A script under `build/` or a session's
scratch space is not a repeatable check, and its result is not gate evidence.

## Verification tiers

A lane iterates on `python3 tools/gate.py --fast` and the focused checks for its
change; it does not run the full gate or `psiv-check candidate` on its branch.
The full gate runs on its PR's head before the steward merges it
([gate and coverage](../DEVELOPMENT.md#gate-and-coverage)).
`psiv-check candidate` runs once per integration candidate, after every reviewed
lane has merged, on the fastest merged process: speedup lanes merge first, so
the others verify on the faster tools. A failing candidate is bisected by its
merge commits, each verified on the same process.

## Flaky tests

A pull request's full gate runs under
[burrow's flaky step](https://github.com/FieldmouseWorks/burrow/blob/main/docs/flaky-tests.md):
the steward's agent runs
`flaky run TusanHomichi/PSIV -- python3 tools/gate.py --wait`. That reads the
quarantine (the open issues titled `flaky: TEST`, labelled `flaky`), writes the
tests whose quarantine has run out to the file `FLAKY_EXPIRED` names, and files
what the gate appended to `FLAKY_REPORT`. Under it the Python suite
(`tools/py_suite.py`) settles each failed test:

- It runs once more, on a fresh pool. If it passes, it's flaky: its failure
  fails nothing, and it's noted on its issue, or opens one, which quarantines
  it. An automated job looks for the cause, and the fix's pull request says
  `Closes #N`, which lifts the quarantine when it merges.
- A test that fails both times fails the step, quarantined or not.
- Two days after its issue opened, a quarantine runs out: until the issue
  closes, the test gets no second try, and its failure fails the step.

The report names each test and nothing else: a test's output can quote the
cartridge. The Rust tests aren't covered: a `cargo test` failure fails the step,
as before. Without the step's two variables (a lane's own runs, `--fast`), every
failure fails.

## Native and original-game comparisons

`tools/native/native_*.gd` drives ordinary Godot input and reads runtime
observations. The campaign itself is replayed by the generic tape driver; the
bespoke drivers that remain use isolated fixtures and debug selectors for
branches and captures the tape does not carry
([native drivers](../campaign/NATIVE_DRIVERS.md) says which and why). A driver
runs under Godot's `--script`, so it must name its run directory with
`PSIV_SAVE_DIR`
([repository instructions](../../AGENTS.md#protect-local-inputs-and-evidence)).
Cartridge comparisons are described in the [oracle guide](../../oracle/README.md).

Output under `build/` holds local logs, captures, and saves; it is not part of
the repository. Use the default desktop viewport for visual checks: a reduced
window can clip camp windows.
