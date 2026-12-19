# Build, run and verify

[Project overview](../README.md) · [Documentation index](README.md)

This guide is developer setup and the checks. Playing needs less: the
[quick start](../README.md#quick-start) covers downloading and starting a
release, and [build from source](../README.md#build-from-source) covers
building a checkout. Deep dives live beside this page:
[toolchains and release builds](development/toolchains.md),
[verification and gate coverage](development/verification.md), and
[heavy-run lock mechanics](development/heavy-lock.md).

## Current environment

This section owns the toolchain versions. The committed GDExtension library
paths cover Linux x86-64, Windows x86-64, and macOS universal. The Steam Deck
build is the same Linux target
([Steam Deck build](development/toolchains.md#a-build-for-the-steam-deck)).
Godot's Compatibility renderer is the shipped client; presentation
certification captures use the Bevy live-planes host over software Vulkan by
default (`--backend godot` keeps the legacy Godot/Xvfb capture available until
Slice 12 retires it). The supported Godot version is the one
[`.godot-version`](../.godot-version) pins (a standard build), with a 1280×800
viewport. Python 3.10 or newer. Rust is the toolchain
[`rust-toolchain.toml`](../rust-toolchain.toml) pins, with edition 2024; rustup
reads that file and installs the toolchain on first use. Each file is the
version's one owner, so a version bump is a one-line change there. Supported
platforms are a [roadmap](ROADMAP.md) decision.

The extraction tools use Python's standard library. Pixel-comparison scripts
also use Pillow and NumPy. The repository's own checks are the Rust binary
`psiv-check` ([Run checks](#run-checks)). The Linux input audit uses `strace`
(included in the development shell). The float source guard is built into
`psiv-check` (`psiv-check float`), using the Rust lexer and `pulldown-cmark` for
CommonMark Rustdoc code blocks. Native automated checks on Linux use Xvfb.

On x86-64 Linux with Nix flakes enabled, `nix develop` (or direnv reading
`.envrc`) provides the pinned Rust toolchain, Python with Pillow/NumPy/ruff,
shellcheck, Xvfb with Mesa llvmpipe, the pinned Godot as `PSIV_GODOT`, and the
Bevy Linux build/runtime libraries with Mesa's Lavapipe Vulkan ICD
(`VK_DRIVER_FILES` / `VK_ICD_FILENAMES` when unset, plus `PKG_CONFIG_PATH` and
`LD_LIBRARY_PATH`). For Godot upgrade checks, download pins
(`tools/godot-downloads.json`), Steam Deck packaging, and release archives, see
[toolchains and release builds](development/toolchains.md).

## Prepare the local pack

From the repository root:

```bash
git clone https://github.com/alechenninger/ps4disasm reference/ps4disasm
git -C reference/ps4disasm checkout --detach 5d8dcb56943d2d9430b702950daab4436fb109e8
./oracle/build_core.sh
cargo run --release --manifest-path rust/Cargo.toml -p psiv-pack -- "/path/to/Phantasy Star IV (USA).md" runtime-pack
```

The accepted US ROM SHA-256 is:

```text
511f35cc11f88316f8b8940e28ab298bd75a4da193672a80172884d6eb913b6a
```

`psiv-pack` verifies the ROM's SHA-256 and builds all 361 real maps. In a
secondary worktree, link shared local inputs and the content-addressed pack
cache with `python3 tools/local_inputs.py link` (forwarding to `psiv-gate
local-inputs link`). For zero-ROM development and CI
smoke runs, `packs/sandbox/` holds the tracked MIT starter pack. See
[local pack and oracle inputs](development/toolchains.md#local-pack-and-oracle-inputs)
and [worktree local-input cache](development/toolchains.md#worktree-local-input-cache)
for details.

## Launch the native game

```bash
cargo build --manifest-path rust/Cargo.toml -p psiv-godot
python3 tools/godot.py prepare
PSIV_SAVE_DIR="$PWD/saves" python3 tools/godot.py run
```

`python3 tools/godot.py run` starts the game from a run root created and
cleaned up by `psiv-native-verify` (`rust/psiv-native-verify/src/run_root.rs`):
a prepared copy of the project beside a snapshot of the built library, removed
when Godot exits (`--keep` keeps it, `--dir` names it, and arguments after `--`
go to Godot). `python3 tools/godot.py prepare` writes
`godot/.godot/extension_list.cfg` through the same helper for opening the
checkout in the editor (`run` prepares its own copy). `godot/run.sh` is a local
convenience launcher with build/launch locking (`rg` and `flock`).

`tools/godot.py` provisions and runs `psiv-native-verify godot`. With no
arguments the command prints the pinned executable's path. The Python
entry point selects its own checkout. For a direct Rust invocation from
outside the checkout, pass `--root DIR` before the subcommand. The
`exit-leaks` command takes only log paths. To test a built extension in the dev shell, use a fresh
save directory and settings path under the Godot lock.

```bash
scratch=$(mktemp -d)
PSIV_SAVE_DIR="$scratch/saves" PSIV_SETTINGS="$scratch/settings.json" \
  python3 tools/heavy_lock.py run --class godot -- \
  rust/target/debug/psiv-native-verify godot run -- --headless --quit
```

`run --dir DIR --replace` checks the extension and the existing run-root
record before removing a kept snapshot. Use `pin --sums-file FILE` with
the release's local SHA512-SUMS.txt or `pin` to fetch it with curl. Both
write the [download pins](development/toolchains.md#nix-development-shell-and-godot-upgrades).

`PSIV_GODOT` names the Godot executable (falling back to `godot` on `PATH`),
verified against `.godot-version` via `tools/godot.py`
(`python3 tools/godot.py check`). For campaign replay, `tools/verify_native_tape.py` launches
`psiv-native-verify tape` and `tools/verify_native_route.py` launches
`psiv-native-verify route`. Both commands reserve the heavy-run lock ([native tape replay](campaign/CAMPAIGN_RUNNER.md#native-tape-replay),
[native drivers](campaign/NATIVE_DRIVERS.md)). Default bindings live in
[PLAYING.md](PLAYING.md#controls) (`godot/project.godot` and
`rust/psiv-data/src/settings.rs`). Set `PSIV_RUNTIME_PACK="$PWD/packs/sandbox"`
to launch against the MIT starter pack without building `runtime-pack/`.

### Bevy development host

The separate [Bevy workspace](../bevy/) implements the shared display planes.
Certification now defaults to the headless Bevy live-planes capture host
(`psiv-bevy-capture`) over software Vulkan; Godot remains the shipped and
published client and stays selectable as the legacy capture backend with
`--backend godot` until Slice 12 retires it.
On Linux, `nix build .#checks.x86_64-linux.bevy-test` runs the zero-ROM
suite, including software Vulkan readbacks and a window under Xvfb.

The Bevy release artifacts are packaged and checked with `psiv-release`:
`bevy-build --platform <linux|windows|macos> --out <dir>` builds `psiv-bevy`
and `psiv-pack` (Linux symbols and glibc check included, macOS universal via
`lipo`); `bevy-notices --out <dir>` writes the Rust-only notices;
`bevy-assemble --platform <platform> --build <dir> --notices <dir> --version
<version> --out <dir>` builds the archive; `bevy-check <archive> --platform
<platform>` verifies its exact contents; and `bevy-smoke <archive> --platform
<platform> --display headless|xvfb` runs the unpacked binaries in an isolated
scratch data root. `.github/workflows/bevy-release.yml` runs the full
build/notices/package/smoke pipeline on Linux, Windows and macOS without
publishing; Godot remains the published release client until the cutover.

On a desktop with the Bevy graphics dependencies, open the MIT sandbox
from the repository root with a fresh save directory.

```bash
scratch=$(mktemp -d)
cargo run --locked --manifest-path bevy/Cargo.toml --bin psiv-bevy-window -- \
  --pack packs/sandbox --scratch "$scratch/window" --max-steps 600
```

Omit `--max-steps` for interactive use. The window defaults to the sandbox.
Bounded verification runs (`--max-steps` or `--max-frames`) disable audio
output so they never open a host device; omit the bound for sound.
The optional `--pack` and direct field boot (`--field`) stay sandbox-only.
To exercise a locally extracted pack from the title, use a fresh scratch
path outside the pack.

```sh
bevy/target/debug/psiv-bevy-window --runtime-pack "$PWD/runtime-pack" \
  --scratch "$scratch/local-window"
```

The preview checks the declared extractor, format, US cartridge digest
and size before creating scratch. It checks the loaded manifest again
before opening the window. Use a pack you built locally, since these
metadata checks cannot establish the authenticity of individual files.
The preview ignores ambient pack, save and settings paths. The window
plays the mounted pack's sound bank at the default mix. It supports
[external music and effects](sound/SOUND_INTEGRATION.md#desktop-preview)
and remains playable if no output device is available.
Pass `--settings path/to/settings.json` to open an explicit player config via
the shared `kit-settings` store (persisting edits across sessions, migrating
v1/v2 files on save with `.vN.bak` backups, locking newer format versions
read-only, quarantining damaged files to `.damaged`, and leaving unmodified
files untouched on no-op runs) while still ignoring ambient `PSIV_SETTINGS` /
`settings.json` paths.
Supported options cover graphics (`aspect_mode`, `scaling_mode`,
`window_scale` unless overridden by `--scale`, `window_mode`, `monitor_index`,
`frame_pacing`, and `reduce_flashes`), audio mix/mute/mono/source mode,
gameplay (`battle_rng_mode`/`battle_rng_seed`, `text_speed`,
`turbo_multiplier`/`always_turbo`, `pause_on_unfocus`), and keyboard/gamepad
`input` bindings + `deadzone_pct`. `WidescreenField` stays at the 320×224
native aperture until `LivePlanes` widens. Pressing `F1` (or selecting
**Options** from the `Esc`/`F10` Pause drawer) opens the four-tab Options
overlay to edit and persist settings live; `--open-options` opens it
directly at startup for bounded frame preview checks.
Pass `--mod <DIR>` (repeatable, all enabled in order) or `--mods-dir <DIR>`
(ordered and toggled by `--settings`'s `mods.entries`) to compose mod overlays,
`.script` scenes, `entry_map`/`entry_spawn` overrides, and external audio read-only
while still ignoring ambient `PSIV_MODS` and user `mods/` directories. `--settings`
files that enable overlays require `--mods-dir` and conflict with explicit `--mod`
lists, and `mods.root` remains rejected in favor of enabling total conversions in
`mods.entries`. When `--mods-dir` or `--mod` overlays or a save-profile notice are
present, interactive Title phases display the `Mods [M]` HUD badge and notice
banner while unmodified runs stay visually identical; selecting **Mods** from the
Pause drawer (or passing `--open-mods` for bounded frame checks) opens the
Installed Mods manager to toggle, reorder, rescan, apply suggested orders, and
live-reload `--mods-dir` configurations into `--settings`. Save-affecting overlays (and sandbox packs loaded with mod resolution)
isolate saves into `<scratch>/saves/mods/<profile>/` with `mod_profile.json`, where
`--seed-slot-0` seeds slot 1 while leaving `<scratch>/saves/` clean.
Interactive runs also enable controller input alongside keyboard input, render the
top-left corner HUD (`TURBO`, `FPS`, unfocus `PAUSED`, and `DEV`), display
top-right Slate-Indigo Glass notification toasts, play UI and FM/PSG preview
chimes in Options/Pause, and save `F12` or Pause-menu PNG screenshots into
`PSIV_SCREENSHOT_DIR` (or `<data_root>/screenshots` in `psiv-bevy`, and
`<scratch>/screenshots` in `psiv-bevy-window`). `psiv-bevy` also supports
`--self-check` (headless 5-part startup check exiting `0`/`1`) and `--dev` /
`PSIV_DEV=1` (event-driven `kit-watch` mod hot reload with `F5` manual reload
and `F6` auto-reload toggle, safely skipped during active battle and isolated
from user saves and `settings.json` on failure). Bounded runs (`--max-frames` /
`--max-steps`) disable both host audio and gamepad plugins.
Otherwise saves stay in `<scratch>/saves/`. `--seed-slot-0` copies a regular save for a
title-screen CONTINUE without modifying the source.

The window chooses an available native adapter by default. On macOS the
platform tests use the default Metal adapter. Windows and Linux also offer
`--platform-fallback` for DX12 WARP and CPU Vulkan respectively. This flag
conflicts with `--software-vulkan`, which requires CPU Vulkan. The finite
window test checks the backend, frame and step counts, and that the pack stays unchanged. The offscreen test also
compares the 320×224 sandbox at boot and again after 24 neutral ticks,
once the opening wipe reveals the field. Both use Metal on macOS, DX12 WARP on
Windows and software Vulkan on Linux. Run them in a desktop session with the
corresponding driver available.

```bash
cargo test --locked --manifest-path bevy/Cargo.toml --test gpu_suite -- \
  platform_sandbox_field --ignored --nocapture
cargo test --locked --manifest-path bevy/Cargo.toml --test windowed_cli -- \
  finite_window_on_platform_adapter --ignored --nocapture
```

The [offscreen controls](../bevy/src/controls.rs) use
`psiv-bevy-preview --scratch "$scratch/checks" verify-all` with a software
Vulkan adapter. They include a fresh-process CONTINUE and deliberate failures
for bad readbacks, missing saves and unavailable battle art.

A field step can change the party. For example, `DoCharStatsUpdate` restores
one HP to an injured android. To check a native slot 1 save before movement,
run `psiv-bevy-preview --pack "$pack" --scratch "$fresh" continue-reader
--expect load-exact --seed-slot-0 "$slot"`. The reader uses the Title menu,
checks the loaded and settled session against every input byte, and records
the loaded frame without taking a step. Both GPU reads must match the full
320×224 software image. For a smaller clamped room, only the margins outside
the map may lack software coverage. The default `load-and-walk` control still
requires full coverage and checks the effect of the step.

For scheduled checks, `psiv-bevy-capture --receipt PATH` takes the same
debug selectors and `PSIV_DEBUG_SHOT_SCHEDULE` as the Godot harness.
Set `PSIV_RUNTIME_PACK` explicitly and leave `PSIV_SETTINGS` unset. Use
a private directory outside the pack for the schedule, receipt and each
new PNG or state file, with an empty private child for `PSIV_SAVE_DIR`.
Each distinct tick reads back one 320×224 viewport. The receipt records
the adapter and a digest of the decoded RGB pixels in schedule order.
The title has no gameplay state file.

For a [save-based schedule](scenes/SCENE_DIALOGUE.md#capture-the-resumed-dialogue),
pair `PSIV_LOAD_SLOT` (1, 2 or 3) with `PSIV_CAPTURE_SOURCE_SAVE` (an
absolute regular file outside the pack and receipt directory, with no
symlink components). The host checks the save for that slot, copies it
into the empty directory and records the visible slot and SHA-256 in
`source_save` only after verifying the boot and both copies. Ordinary
certification and ending captures exclude save inputs.

Use [scheduled battle replay](campaign/NATIVE_DRIVERS.md#replay-battle-inputs-at-scheduled-ticks)
to observe command menus on both sides of an ordinary pad press.

To run the full comparison plan, use
`python3 tools/certify.py`, which defaults to the [Bevy capture
backend](development/verification.md#compare-bevy-captures); pass `--backend
godot` only for the legacy Godot comparison.

The [ending capture mode](scenes/89_Ending.md) reads back completed phases
selected from the live plane and palette state.

#### Replay a tape without a display

`psiv-bevy-tape` feeds the shared input sequencer through a fresh Bevy
app. This example boots the sandbox through the title screen, consumes
24 neutral inputs and records the last gameplay state.

```bash
scratch=$(mktemp -d)
scratch=$(cd "$scratch" && pwd -P)
mkdir -m 700 "$scratch/out" "$scratch/saves"
printf 'psiv-tape 1\nstart new-game\nframes 24\npads\n00 24\n' > "$scratch/idle.tape"
cat > "$scratch/request.json" <<EOF
{"tape":"$scratch/idle.tape","checkpoints":[],
 "observations":[{"label":"settled","frame":24}]}
EOF
env -u PSIV_SETTINGS PSIV_RUNTIME_PACK="$PWD/packs/sandbox" PSIV_SAVE_DIR="$scratch/saves" \
  cargo run --locked --manifest-path bevy/Cargo.toml --bin psiv-bevy-tape -- \
  --request "$scratch/request.json" --out "$scratch/out"
```

Use absolute paths and separate empty private directories for each run.
The [request and report fields](../rust/psiv-data/src/tape_replay.rs) cover
CONTINUE from a copied save, ordinary camp SAVE, chapter checkpoints and
state observations. Frame 1 consumes pad byte 0. The output directory holds
`native.json`, one `checkpoint-N.sram` per reached checkpoint (starting at 0)
and the final `slot_1.snapshot.sram` when available. A mismatch fails the
command and preserves the actual checkpoint bytes.

To capture an observation, set `"capture":true` on its request and use
the same software Vulkan setup as for [scheduled captures](development/verification.md#compare-bevy-captures).
The separate display reads the live planes **after** the requested input,
before replay applies the next one. Labels at the same frame share a single
320×224 RGB readback. Each gets its own `observations/<label>.png`. The
`graphics` record in `native.json` identifies the adapter, readback count,
completed ticks and RGB hashes. Observation rows pin the PNG file hashes.
Without capture requests the app needs no graphics device. Use the
[native replay driver](campaign/CAMPAIGN_RUNNER.md) for Godot viewport
captures and memory measurements.

For an independent check of the report, saved files and captured PNGs, run
the [Bevy tape verifier](development/verification.md#verify-bevy-replay).

## Working with agents

Agent-assisted contributions read [AGENTS.md](../AGENTS.md) and the
[agent workflow](AGENT_WORKFLOW.md) before choosing a verification run.

## Run checks

The full gate commands, from the repository root:

```bash
cargo run --locked --quiet --manifest-path rust/Cargo.toml --target-dir "${CARGO_TARGET_DIR:-rust/target}/psiv-check" -p psiv-check -- all
PYTHONPATH=. python3 tools/py_suite.py
cargo fmt --manifest-path rust/Cargo.toml --all --check
cargo test --manifest-path rust/Cargo.toml --workspace --no-fail-fast
cargo clippy --manifest-path rust/Cargo.toml --workspace --all-targets -- -D warnings
PSIV_GODOT_SLOTS=4 nix develop --command python3 tools/certify.py --jobs 4
```

`python3 tools/gate.py` runs this exact list from one entry point and writes a
receipt ([Gate and coverage](#gate-and-coverage)). The `certify` command runs
the Bevy capture backend by default; `PSIV_GODOT_SLOTS=4` still sizes the
capture-worker slot budget (the lock class is named `godot`).

The per-commit fast tier is `python3 tools/gate.py --fast`. It runs this list,
in order, with the same receipt format (`tier: "fast"`, directory suffix
`-fast`):

```bash
cargo run --locked --quiet --manifest-path rust/Cargo.toml --target-dir "${CARGO_TARGET_DIR:-rust/target}/psiv-check" -p psiv-check -- all
cargo fmt --manifest-path rust/Cargo.toml --all --check
cargo clippy --manifest-path rust/Cargo.toml --workspace --all-targets -- -D warnings
PYTHONPATH=. python3 tools/py_suite.py --fast
cargo test --manifest-path rust/Cargo.toml --workspace --no-fail-fast
```

For Rust helper provisioning (`psiv-gate helpers`), the Linux `strace` pack
input audit (`rust/psiv-pack/tests/inputs.rs`), `py_suite.py` workers,
`CARGO_BUILD_JOBS`/`RUST_TEST_THREADS` caps, `psiv_testkit::scratch_dir`, and
test/dev build profiles, see
[verification and gate coverage](development/verification.md).

### Pack infrastructure coverage

`psiv-pack` is the sole builder. Its Rust tests preserve the extraction
contracts ported before Python retirement. The full gate runs these as part of
`cargo test --workspace`; only absent local inputs may skip their retail cases.

| Concern | Contract owner |
| --- | --- |
| ROM-only input boundary | `rust/psiv-pack/tests/inputs.rs` audits the real release CLI and rejects injected undeclared reads, including symlink and thread cases. |
| Manifest and whole builds | `rust/psiv-pack/src/infrastructure_tests.rs` checks ROM identity, references, hashes, PNG totals, canonical JSON, versions, categories and identical serial/parallel builds. |
| Section assembly | `rust/psiv-pack/src/lib.rs` tests claims, progress, parallel assembly and failed/panicking sections; infrastructure tests reject non-object fragments and a manifest after failure. |
| Decoder cache | `rust/psiv-pack/src/decode/mod.rs` checks keys, build/ROM lifetimes, shared results across threads and cached deterministic errors. |
| Atomic install | `rust/psiv-pack/src/install.rs`, `rust/psiv-pack/src/install_tests.rs`, and `rust/psiv-pack/src/install_contract_tests.rs` cover failures, crashes, old readers, retention, alias races, staging recovery, rollback and directory fallback. |
| CLI and callers | `rust/psiv-pack/tests/cli.rs`, `rust/psiv-release/tests/` and `rust/psiv-gate/tests/local_inputs.rs` check the program protocol, packaging and repository consumers. |
| Writers and primitives | Frozen synthetic acceptance vectors in `rust/psiv-pack/tests/fixtures/harness.json`, `rust/psiv-pack/tests/harness.rs` and `rust/psiv-pack/tests/primitives/` check JSON, PNG CRCs/decoded identity, bounds and decoder behavior. |

The legacy Python `psiv_tools/` package, Python extractor facades, emitters,
installer, and duplicate Python extractor test suites are retired;
`rust/psiv-pack/` owns all runtime extraction, contract tests, and retail
checks, and the event census (`psiv-check event-census`) reads its map and
dialogue inputs through `psiv_pack::event_inputs`. The Godot launcher census
runs under `psiv-check docs` in `rust/psiv-check/src/godot_launch.rs`. Pack
version and staging ignore checks live in
`rust/psiv-gate/tests/local_inputs/gitignore_inputs.rs`.
On Linux, `rust/psiv-native-verify/tests/godot/live.rs` checks that the real
engine needs the prepared class index and maps only the run-root extension.
With the pinned engine and the checkout's debug extension built, run
`cargo test --manifest-path rust/Cargo.toml -p psiv-native-verify --test godot live:: -- --nocapture`.
Each case reports completion or a missing prerequisite and reserves one Godot
slot when run outside the gate.

### Gate and coverage

Hosted CI (`.github/workflows/ci.yml`) runs native parallel Rust, Bevy, and
Python checks on every pull request and push to `main` from the tracked tree
alone (`psiv-check`, `cargo fmt`, strict Clippy, non-pack Rust tests,
gate/certify/fixture/host/platform Python tests, and Bevy software Vulkan/Xvfb
checks). On pull requests, once reviews are clean, the steward runs
`tools/pr_gate.py` (`python3 tools/gate.py --wait`) on the machine with the
local inputs and publishes the `gate` status.

`python3 tools/gate.py` runs the six full-gate commands across three concurrent
lanes (`GATE_LANES`) under the gate lock (`build/gate/.lock`) and exclusive
[heavy-run lock](#heavy-run-lock) (`build/continuation-heavy.lock`), writing
logs and `receipt.json` under `build/gate/<UTC stamp>-<short sha>/`. Report a
gate result from that receipt. Old timestamped receipts under `build/gate/` and
`build/certify/` can be reclaimed with
`cargo run --manifest-path rust/Cargo.toml -p psiv-release -- prune-receipts --dry-run`.

For full hosted-CI coverage, steward worktree isolation (`psiv-gate worktree`),
`psiv-check candidate` / `psiv-campaign resume-check`, float guard rules, verification
tiers, flaky-test quarantine, and native/original-game comparison policy, see
[verification and gate coverage](development/verification.md#hosted-ci-steward-gate-and-candidate-verification).

### Heavy-run lock

Heavy runs share one machine through `<main checkout>/build/continuation-heavy.lock`
(`tools/heavy_lock.py`). Classes (`exclusive`, `build`, `extension`, `godot`,
`python`, `pack`), unit budgeting (`PSIV_LOCK_UNITS`, `PSIV_GODOT_SLOTS`),
atomic pack swaps, lock ordering, priority queues, and diagnostics are
documented in [heavy-run lock mechanics](development/heavy-lock.md).

Measured peaks that size each class (one run each on the 8-core 13.5 GB host;
2026-10-16 rows capped at 2.3 GHz, `0.1 s` at `4abbbc2`, others `0.2 s` at
`20a76de`; `#157` rows 2026-10-18 at `0c64b19` uncapped; `#166` rows with
`tree_rss` (commit `6da25cd`, now `psiv-gate tree-rss`):

| Job | Wall | Tree peak RSS | `time -v` max RSS | Pack | Class |
| --- | ---: | ---: | ---: | --- | --- |
| `cargo build --release -p psiv-campaign`, cold target, default jobs | 49 s | 1,073 MB | 633 MB | - | `build` |
| the same, after touching `psiv-core` | 45 s | 1,060 MB | 629 MB | - | `build` |
| `cargo build -p psiv-godot` (dev), cold target | 88 s | 3,609 MB | 3,617 MB | - | `extension` |
| the same, 0.1 s | 93 s | 3,608 MB | 3,591 MB | - | `extension` |
| the opt-level-3 extension build ([native tape replay](campaign/CAMPAIGN_RUNNER.md#native-tape-replay)), `CARGO_BUILD_JOBS=2`, cold, 0.1 s | 380 s | 4,817 MB | 3,018 MB | - | `exclusive` |
| the same at default jobs, cold, 0.1 s | 264 s | 5,582 MB | 4,140 MB | - | `exclusive` |
| `cargo build --workspace` (dev), cold, 0.1 s | 87 s | 3,523 MB | 3,496 MB | - | `extension` (compiles `psiv-godot`) |
| `cargo test --workspace --exclude psiv-godot --no-run`, cold, 0.1 s | 255 s | **2,964 MB** | 900 MB | - | `build` (sizes it) |
| `cargo clippy --workspace --all-targets`, cold, 0.1 s | 90 s | 2,560 MB | 1,984 MB | - | `build` |
| `cargo build --release -p psiv-campaign`, cold, 0.1 s | 92 s | 974 MB | 627 MB | - | `build` |
| `cargo test --workspace --no-run`, cold, default jobs (8), #157, 2.8 GHz | 191 s | **4,979 MB** | - | - | `exclusive` in the gate (its peak); `extension` outside it (sizes it) |
| the same, `CARGO_BUILD_JOBS=4`, #157, 2.6 GHz | 216 s | 3,999 MB | - | - | `exclusive` |
| the same, `CARGO_BUILD_JOBS=1`, #157, 2.5 GHz | 583 s | 2,824 MB | - | - | `exclusive` |
| `cargo clippy --workspace --all-targets`, warm | 25 s | 1,762 MB | 525 MB | - | `build` |
| `cargo test -p psiv-data`, built | 5 s | 291 MB | 199 MB | reads | `build` |
| `cargo test -p psiv-core`, built | 2 s | 263 MB | 133 MB | reads | `build` |
| `cargo test -p psiv-runtime`, built | 69 s | 102 MB | 123 MB | reads | `build` |
| `cargo test -p psiv-sound`, built | 1 s | 36 MB | 77 MB | none | `build` |
| `cargo test -p psiv-godot`, built | 5 s | 63 MB | 33 MB | reads | `extension` (compiles `psiv-godot`) |
| `cargo test -p psiv-campaign`, built | 38 s | 149 MB | 118 MB | reads | `build` |
| the workspace `cargo test --test-threads=1`, built (the gate before #157) | 123 s | 292 MB | 199 MB | reads | `exclusive` (the gate) |
| the gate's workspace `cargo test`, built, default threads (8), #157, 2.7 GHz | 47 s | 364 MB | - | reads | `exclusive` (the gate) |
| the same, `--test-threads=4`, #157, 2.8 GHz | 53 s | 305 MB | - | reads | `exclusive` |
| the same, `--test-threads=2`, #157, 2.6 GHz | 78 s | 305 MB | - | reads | `exclusive` |
| the same, `--test-threads=1`, #157, 2.5 GHz | 133 s | 305 MB | - | reads | `exclusive` |
| the Python suite (`unittest discover -s tests`, 1,648 tests) | 229 s | 815 MB | 813 MB | reads | `python` |
| the same, 1,822 tests, one process, #166, 2.5 GHz, load 1.6 | 270 s | 926 MB | - | reads | `python` |
| `tools/py_suite.py`, 2 workers, #166, 2.7 GHz, load 2.2 | 151 s | 1,115 MB | - | reads | `exclusive` (the gate) |
| the same, 3 workers, #166, 2.8 GHz, load 4.9 | 117 s | 1,188 MB | - | reads | `exclusive` |
| the same, 4 workers (the gate's), #166, 2.9 GHz, load 4.2 | 91 s | 1,256 MB | - | reads | `exclusive` |
| the same, 5 workers, #166, 2.8 GHz, load 4.6 | 92 s | 1,347 MB | - | reads | `exclusive` |
| the same, 6 workers, #166, 2.7 GHz, load 5.8 | 93 s | 1,450 MB | - | reads | `exclusive` |
| the same, 8 workers, #166, 2.6 GHz, load 8.5 | 100 s | 1,639 MB | - | reads | `exclusive` |
| the fast tier's Python step before the runner (`build/py-par/base-tools/gate.py --quick-unittest`, 1,593 tests), #166, 2.5 GHz | 154 s | 883 MB | - | reads | `exclusive` (the gate) |
| `py_suite.py --fast`, 4 workers, #166, 2.9 GHz, load 2.9 | 56 s | 1,197 MB | - | reads | `exclusive` (the gate) |
| a full pack build (`psiv-pack`, release), #216, 4.0 GHz, load 15 | 3.2 s | 320 MB | - | writes | `pack` |
| one certify pair (`--only battle-0x88 --jobs 1`, Godot and Xvfb) | 8 s | 418 MB | 340 MB | reads | `godot` |
| one headless `psiv-campaign run` chapter (`academy`) | 0.4 s | - | 28 MB | reads | none |

"Built" means the test binaries were compiled first, so the row is the test run
alone; compiling them is the `--no-run` row. Compilation, not the pack, sets a
cargo invocation's memory (`build`, or `extension` when it can compile
`psiv-godot`).

### Flaky tests

A pull request's full gate runs under burrow's flaky step (`FLAKY_EXPIRED` and
`FLAKY_REPORT`): failed Python tests get one retry on a fresh pool, and a pass
on retry quarantines the test on its `flaky: TEST` issue (expiring after two
days). Rust tests are never retried. See
[flaky tests](development/verification.md#flaky-tests) for the full policy.

### File size

Source files stay under 1,000 lines. A change that touches a file over the limit
reorganizes it into cohesive modules in the same change. Generated and data
files are exempt: `*.json`, `*.tsv`, `*.csv`, `*.lock` and
`**/replay_fixtures/**`. That list is `EXEMPT` in `rust/psiv-check/src/size.rs`,
which owns the rule; this document names the same globs.

`psiv-check size` scans every file of the change that is text (no NUL byte in
its first 8 KiB) and fails on a non-exempt file over the limit. The change is
what a commit made with `git add -A` would contain - a new unstaged file
included - as `rust/psiv-check/src/repo_files.rs` lists it for every check of
`psiv-check` (`tools/repo_files.py` gives the same answer to the Python tools).
The gate's first step (`psiv-check all`) and
hosted CI's `size` check run the rule, so the limit is a gate check rather than
a reviewer's memory.

The rule has one form and no exceptions list: `EXEMPT` is the only carve-out,
and any other file over the limit fails, so the way past it is to reorganize the
file into cohesive modules. The guard takes no argument that could record a
file the rule should pass.

### Memory-verdict prerequisite

A Python or Godot reservation cannot compile the verifier. Build it first
when running the launcher checks or replaying a tape under an inherited
reservation.

```bash
python3 tools/heavy_lock.py run --class build -- cargo build --locked --manifest-path rust/Cargo.toml -p psiv-native-verify
python3 tools/heavy_lock.py run --class python -- python3 -m unittest tests.test_verify_native_tape tests.test_memory_policy_startup
```

The verifier checks an existing binary's embedded source identity before
reusing it; a stale binary needs the prerequisite again. The same
`psiv-native-verify` binary serves run-root snapshots and `prepare`, so this
prerequisite also covers `tests.test_run_root` and
`tools/godot.py` calls under a narrow holder. The tape and route commands
reserve a Godot slot after provisioning. For a direct `godot run` under a
narrow lock, provision the verifier before taking the slot.
Nix checks receive their helper binary as a declared derivation dependency.
