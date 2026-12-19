# Toolchains, Nix shell, and release builds

[Build, run and verify](../DEVELOPMENT.md) · [Documentation index](../README.md)

Detailed environment, Godot version bump, local-input preparation, Steam Deck,
and release-packaging notes for [DEVELOPMENT.md](../DEVELOPMENT.md).

## Nix development shell and Godot upgrades

On an x86-64 Nix host with flakes enabled, `nix develop` (or direnv reading
`.envrc`) enters a shell with Python (Pillow, NumPy, and ruff), the Rust
toolchain [`rust-toolchain.toml`](../../rust-toolchain.toml) pins, shellcheck,
Xvfb with Mesa's software rasterizer, and the official Godot build that
[`.godot-version`](../../.godot-version) pins, exported as `PSIV_GODOT`. That
Godot is set up for headless and Xvfb runs (the checks' paths); for interactive
play on a desktop GPU, set `PSIV_GODOT` to the host's own Godot.

[`tools/godot-downloads.json`](../../tools/godot-downloads.json) holds the
pinned release's downloads and Godot's published SHA-512 sums for them: the
editor zip the shell runs and the export templates a release build uses.
Renovate opens a PR when Godot releases, held until the checks
[#133](https://github.com/TusanHomichi/PSIV/issues/133) sets for a bump pass on
it ([`renovate.json`](../../renovate.json)); a bump of `.godot-version` also
runs `python3 tools/godot.py pin`, which writes the new version's downloads
there (`psiv-check docs` fails until it has:
[`godot_pins.rs`](../../rust/psiv-check/src/godot_pins.rs)). The shell's Python links stock
zlib, whose PNG bytes differ from zlib-ng's for the same pixels. That changes
no digest: every hash that names an image, in the tests and in the pack's
`png_sha256` fields, is `image_sha256` from
[`rust/psiv-pack/src/png.rs`](../../rust/psiv-pack/src/png.rs), taken over what
the file decodes to.

Godot patch releases are taken when they land. A bump changes `.godot-version`
and runs `python3 tools/godot.py pin`. The Rust command uses `curl` to fetch
the release's `SHA512-SUMS.txt`. Pass `--sums-file FILE` to check a local
copy instead. A new minor version also moves gdext's
`api-4-N` feature in [`rust/psiv-godot/Cargo.toml`](../../rust/psiv-godot/Cargo.toml)
and `compatibility_minimum` in [`godot/psiv.gdextension`](../../godot/psiv.gdextension)
to it. The bump is proven by the checks
[#133](https://github.com/TusanHomichi/PSIV/issues/133) set: certify at
0.000000, the whole-route native replay with the memory bracket
(`tools/verify_native_route.py --rss-every ...`,
[native tape replay](../campaign/CAMPAIGN_RUNNER.md#native-tape-replay)), the
full gate, and an audio capture byte-identical between the old and the new
engine: Godot's Movie Maker records the debug battle under Xvfb from a run root
with `PSIV_SAVE_DIR` set to a fresh directory,
`PSIV_DEBUG_BATTLE=0x88 python3 tools/godot.py run -- --rendering-driver opengl3 --fixed-fps 60 --write-movie OUT/f.png --quit-after 900`,
once per engine with that engine's build of the extension, and the two `f.wav`
files are compared by hash.

## Local pack and oracle inputs

The disassembly checkout (`reference/ps4disasm`) is a research reference: the
tests, the oracle, and the documents cite it, and the pack does not read it.
The commit pinned in [Prepare the local pack](../DEVELOPMENT.md#prepare-the-local-pack)
is the one the citations were checked against. `psiv-pack` verifies the ROM's
SHA-256 and refuses any other image; the ROM is an argument to `psiv-pack` and
can live anywhere.

`./oracle/build_core.sh` fetches Genesis Plus GX at its pinned commit
`2d7131c5efa606f649d36e1685a8ca47c24f31b3` into the ignored `oracle/gpgx-src/`,
applies `oracle/patches/`, and builds the oracle's core (it needs `git`, GNU
`patch`, `make`, and a C toolchain). Only the oracle uses it: the game's Rust
build uses the standalone [`opn2`](https://github.com/TusanHomichi/opn2)
and [`sn76489`](https://github.com/TusanHomichi/sn76489) crates from crates.io
for the YM2612 and SN76489 PSG. Chip changes,
examples and signal tests live [upstream](https://github.com/TusanHomichi/opn2/blob/main/CONTRIBUTING.md).
Run the [mixer tests](../FEATURE_MAP.md) in PSIV after updating the crates.

The oracle host is separate and needs no preparation step: `./oracle/verify.sh`
and every entry point that runs the host compile `oracle/host/` themselves
through `psiv-oracle` (`rust/psiv-oracle/`), and a binary built from other
sources is rebuilt rather than run
([oracle guide](../../oracle/README.md#building-the-host-and-why-it-cannot-be-stale)).

The full pack includes all 361 real maps (`psiv-pack` always builds the complete
map set). The ROM, disassembly checkout, and generated pack are
[local inputs](../../AGENTS.md#protect-local-inputs-and-evidence).

`generated/` (from the retired Python research extractor) is no runtime,
oracle, or test input: the oracle tools and the tests read the battle and
dialogue tables from the runtime pack
([research outputs](../EXTRACTION.md#research-outputs)), and Git still ignores
it.

A pack built by an older extractor fails to load with an explicit rebuild
message; rerun the full pack command. Preserve any pack that retained evidence
depends on before regenerating it.

For zero-ROM development and CI smoke runs, `packs/sandbox/` holds the tracked
MIT starter pack; regenerate it after generator edits with:

```bash
cargo run --manifest-path rust/Cargo.toml -p psiv-pack -- sandbox packs/sandbox
```

## Worktree local-input cache

A worktree takes local inputs from the main checkout: in the worktree, run
`python3 tools/local_inputs.py link` (which forwards to `psiv-gate local-inputs
link`; `psiv-gate local-inputs prune` reclaims expired cache entries and
abandoned staging, and `rust/psiv-gate/src/local_inputs.rs` owns the cache
policy). It links each local input the main
checkout has, except `runtime-pack`, which belongs to a commit's builder rather
than to the main checkout, and `generated/`, which no worktree needs. The pack
links to a shared cache under the main checkout's `build/inputs/`, one entry per
version of what builds it (the Git trees of what `psiv-pack` is built from,
`oracle/fixtures/`, and the ROM). The first worktree that needs an entry builds
it under the heavy-run lock, from a copy of exactly those inputs taken from Git
and the main checkout; any other worktree that needs it meanwhile waits, checks
its inputs again, and then links the same one. So a gate job or lane on a new
builder builds the pack once, not once per job. An entry is read-only once
built, so nothing can change it under another job.

A worktree with uncommitted changes under those paths has no entry and is
refused: build the pack in place there
([Prepare the local pack](../DEVELOPMENT.md#prepare-the-local-pack));
`psiv-pack` replaces a link at its output with the worktree's own directory
rather than write through it. The steward's gate job runs pinned
`origin/main`'s `psiv-gate local-inputs link` directly from the same Git
ODB-built executable used for `psiv-gate worktree`, so a commit from before it
still gets the cache without executing candidate or working-tree Python.

## A build for the Steam Deck

The Deck runs the Linux release archive, installed the way the
[player's guide](../PLAYING.md#download-and-start) says. To try a branch there,
run the release workflow on it and take its Linux archive:

```bash
gh workflow run release.yml --ref <branch>
gh run download <run-id> --name archive-linux
```

Unpack the archive on the Deck and start `psiv`. It reads its pack and
keeps its saves in `~/.local/share/PSIV`, so a pack there that suits this
version is used as it is, and otherwise the setup screen asks for the ROM. The
workflow builds Linux on the oldest Ubuntu runner GitHub offers. The Linux build
checks both `psiv` and `psiv-pack` with `readelf` and refuses glibc
requirements above SteamOS's 2.41; a build on a newer distribution can otherwise
link symbols the Deck cannot load.

## Release archives

Players download one archive per system — Linux, Windows, and macOS — which the
[player's guide](../PLAYING.md) describes. The
[release workflow](../../.github/workflows/release.yml) builds them on GitHub's
runners with [`psiv-release`](../../rust/psiv-release/src/lib.rs), which owns
the steps: each system's Bevy host (`psiv`, `PSIV.exe`, or `PSIV.app`) and
`psiv-pack`, the Rust-only
[third-party notices](../../rust/psiv-release/src/notices.rs), and an archive
per system that is checked for exactly the files a release holds and smoked as
a first run on its own system (under Xvfb with software Vulkan on Linux, and
headless self-checks on every platform). It runs on every pull request that
touches the packaging, and pushing a version tag (for example `v1.1.0`)
publishes the archives as that tag's GitHub release.

The notices identify the exact PSIV source revision, list every linked Rust
crate's license, and include the license texts. Pull-request and manual workflow
runs validate archives without publishing a release; never send private ROM
inputs to those runners.
