# E7: jgenesis capability and agreement spike

Experiment E7 of the shared-kit plan (PSIV#885, plan v3): can
[jgenesis](https://github.com/jsgroth/jgenesis) replace Genesis Plus GX as
PSIV's emulator oracle, and can its SNES and NES cores give Pendulum and
`audible` real-cartridge oracles? This directory is the evidence: a
standalone workspace, the measurements, and the recommendation for W2.

Nothing here ships. jgenesis is GPL-3.0, so the workspace is not a member of
`rust/`, and [`rust/deny.toml`](../../rust/deny.toml) keeps it out of the
shipped graph ([licence boundary](#licence-boundary)).

## Verdict

Measured against the E7 pass mark:

| Pass mark | Result |
|---|---|
| Zero unexplained RAM differences on deterministic tapes | **Met**, once both cores are compared per game frame. On the title, field, NPC, cutscene and save tapes, the only outside-stack difference is `$FFFFEF23`, the saved VDP status byte. It differs in the sprite-collision bit, which the game never reads. Before the battle, tape 07 adds the sound driver's RAM, which runs per V-interrupt rather than per game frame. Traced per emulator frame over all 768 driver bytes, every byte equals gpgx's value 0 to 2 frames later on 28998 of 28999 frames. The one exception is a single-frame excursion in two music counters on the title, which no game-frame sample sees ([details](#work-ram)). Battle RNG is the known risk, and state diverges right after the first battle's RNG reads, as the plan predicted. |
| A written list of the upstream changes needed | **Done**: [U1 to U7](#upstream-proposals). All were prototyped locally against the pinned revision except U5 and U7, and none has been submitted. |
| Real-cartridge WRAM and frame capture for Pendulum | **Met with U3 and U4.** Chrono Trigger boots in `snes-core` with identical frames on every run. WRAM is readable only with U3, and repeatable only with U4's seed, because the pristine core fills power-on RAM from the OS. Tecmo Super Bowl behaves the same in `nes-core`. |

Recommendation: build W2 on the seam prototyped here, with jgenesis as
the lockstep backend. Gate it on U1 to U4 landing upstream, and leave
PSIV's battle HV traces to the owner
([recommendation](#recommendation-for-w2)).

## Layout

| Crate | Licence | What it is |
|---|---|---|
| `oracle-kit` | MIT | A sketch of the `kit-oracle` seam. `EmulatorBackend` (power on, step a frame, work RAM) is required. `VideoInspect`, `EventTrace` and `SaveStates` are optional capabilities, and per-console types (`genesis::VdpState`, `DacLadder`, `SramLayout`) sit beside them. No dependencies. |
| `backend-jgenesis` | GPL-3.0-only | `genesis-core`, `snes-core` and `nes-core` behind the seam: headless renderer, audio, input and save sinks. |
| `backend-libretro` | MIT | Genesis Plus GX (the `.so` from `oracle/build_core.sh`), dlopened the way `oracle/host/psiv_oracle.c` drives it. It is the seam's second implementation. |
| `lockstep` | GPL-3.0-only | The runner: `tape`, `record-clock`, `bench`, `boot`. |

## Pinned revision

`jsgroth/jgenesis` at `f4558c40f1852fe497c90472011acc60acf64fc5`
(2026-12-08, "renderer: allow backend cores to specify frame times for
individual frames ..."), by git revision in `Cargo.toml` and never
vendored. Browse it at
<https://github.com/jsgroth/jgenesis/tree/f4558c40f1852fe497c90472011acc60acf64fc5>.

jgenesis paths below are spelled under `upstream-checkout/`, the local
clone, which is ignored. Every line number comes from the pinned commit as
published (`git -C upstream-checkout show HEAD:<path>`), never from the
patched working tree.

## Building

Inside the repository's dev shell, with at most four build jobs:

```sh
cd oracle/jgenesis-spike
CARGO_BUILD_JOBS=4 nix develop ../.. --command cargo build --release --locked
CARGO_BUILD_JOBS=4 nix develop ../.. --command cargo test --release --locked
```

That is the **plain build**, against the pristine pinned revision. Some
capabilities (`--boundary vblank`, `--hv`, `--pc-watch`, SNES/NES work RAM,
`--ram-seed`) exist only in the **upstream-proposals build** and are refused
with a typed error elsewhere.

### Prototype patches

The upstream-proposals build compiles the `upstream-proposals` feature
against a local checkout of the same revision with the U1 to U4 prototype
applied. The patch is local and ignored: `out/upstream-0001-oracle-hooks.patch`
(10 files, +155/-10). The checkout is `upstream-checkout/`, also ignored. It
was never sent upstream. Cargo's `[patch]` override points the pinned git
dependency at the checkout without editing `Cargo.toml`:

```sh
git clone https://github.com/jsgroth/jgenesis upstream-checkout
git -C upstream-checkout checkout f4558c40f1852fe497c90472011acc60acf64fc5
git -C upstream-checkout apply ../out/upstream-0001-oracle-hooks.patch
cp Cargo.lock out/Cargo.lock.pristine
P=(); for c in genesis-core:backend/genesis-core genesis-config:config/genesis-config \
  jgenesis-common:common/jgenesis-common snes-core:backend/snes-core \
  snes-config:config/snes-config nes-core:backend/nes-core nes-config:config/nes-config; do
  P+=(--config "patch.'https://github.com/jsgroth/jgenesis'.${c%%:*}.path='$PWD/upstream-checkout/${c#*:}'"); done
CARGO_BUILD_JOBS=4 nix develop ../.. --command cargo build --release \
  --target-dir target/upstream --features lockstep/upstream-proposals "${P[@]}"
cp out/Cargo.lock.pristine Cargo.lock   # the override rewrites the lockfile
```

Results on this machine, 2026-12-10:

| Build | Result |
|---|---|
| Plain: `cargo build/test --release --locked` | builds with no warnings; 7 tests pass (`oracle-kit` 5, `lockstep` 2) |
| Upstream proposals: the same with `cargo test` | builds with no warnings; the same 7 tests pass |
| The patched checkout's own `cargo test -p genesis-core -p snes-core -p nes-core` | 7 pass, including nes-core's `randomized_ram_on_startup`, which the patch touches |
| `cargo fmt --check` and `cargo clippy --release --locked --all-targets` (plain) | clean |
| `Cargo.lock` after both | unchanged from the pinned git lockfile |

## Capability audit

These are the five oracle hooks PSIV uses today
(`oracle/host/psiv_oracle.c`, `oracle/patches/`), checked against each
pristine core. **Yes** means usable as published, **Partial** means usable
with a cost or a gap, and **No** means not reachable through the public API.

| Hook | `genesis-core` | `snes-core` | `nes-core` |
|---|---|---|---|
| `--ram-patch` (write work RAM between frames) | **Yes.** `GenesisDebugCommand::EditMemory` (`upstream-checkout/backend/genesis-core/src/api/debug.rs:314`), applied synchronously by `GenesisDebugger::process_command` (`upstream-checkout/backend/genesis-core/src/api/debug.rs:1058`) on `GenesisMemoryArea::WorkingRam` (`upstream-checkout/backend/genesis-core/src/api/debug.rs:68`). | **No.** `Memory::write_wram` exists (`upstream-checkout/backend/snes-core/src/memory.rs:124`), but the `SnesEmulator::memory` field is private (`upstream-checkout/backend/snes-core/src/api.rs:156`) and so is the module (`upstream-checkout/backend/snes-core/src/lib.rs:7`). There is no debugger. | **No.** `Bus::cpu_internal_ram` is private (`upstream-checkout/backend/nes-core/src/bus.rs:772`), so is `NesEmulator::bus` (`upstream-checkout/backend/nes-core/src/api.rs:92`), and there is no debugger. |
| Work RAM read (every lockstep frame) | **Partial.** The only public path is `to_debug_state` (`upstream-checkout/backend/genesis-core/src/api/debug.rs:143`), which clones the whole machine, cartridge ROM included, on every read. U3 adds a borrowed slice. | **No.** `Memory::read_wram` (`upstream-checkout/backend/snes-core/src/memory.rs:120`) is public, but sits behind the same private field. U3. | **No** (`upstream-checkout/backend/nes-core/src/bus.rs:772`). U3. |
| `--load-sram` | **Yes**, with one trap. `GenesisEmulator::create` loads `"sav"` (`upstream-checkout/backend/genesis-core/src/api.rs:112`), but the header-declared RAM is silently zeroed when the save has the wrong length (`upstream-checkout/backend/genesis-components/src/cartridge/external.rs:115-118`). The backend checks the length first. jgenesis keeps RAM on odd addresses packed, whereas gpgx exposes the whole span, so `oracle-kit` defines the packed form as canonical (`genesis::SramLayout`). | **Yes.** `"sav"` is loaded at `upstream-checkout/backend/snes-core/src/api.rs:187`. | **Yes.** `"sav"` is loaded at `upstream-checkout/backend/nes-core/src/api.rs:120`. |
| Video internals | **Partial.** VRAM, CRAM and VSRAM are readable through the same full snapshot. Registers come only as display strings (`upstream-checkout/backend/genesis-components/src/vdp/debug.rs:151`), so they are not compared (U5). The scanline is public on `Vdp` (`upstream-checkout/backend/genesis-components/src/vdp.rs:2051`), but `GenesisEmulator::bus` is private (`upstream-checkout/backend/genesis-core/src/api.rs:83`), so a frontend cannot choose where a frame ends. The core reports `FrameRendered` at line 232 (`upstream-checkout/backend/genesis-components/src/vdp.rs:1787`), after V-int (U1). | **Partial.** `copy_cgram` and `copy_vram_*` (`upstream-checkout/backend/snes-core/src/api.rs:241-257`) return decoded colours for a debugger window, with no raw VRAM, CGRAM, OAM or PPU registers. | **Partial.** `copy_nametables`, `copy_oam` and `copy_palette_ram` (`upstream-checkout/backend/nes-core/src/api.rs:292-300`) return decoded colours only. |
| HV-counter trace (PC and value of every beam-counter read) | **No.** The read at `upstream-checkout/backend/genesis-core/src/bus.rs:682` has no observer. A memory breakpoint (`upstream-checkout/backend/genesis-core/src/api/debug.rs:333-339`) halts rather than records, and does not capture the value. U2. | **No.** `$213C`/`$213D` are read at `upstream-checkout/backend/snes-core/src/ppu.rs:1541-1542` with no observer. | **Not applicable.** The NES has no beam-counter register. |
| PC/cycle trace | **No.** Execute breakpoints exist (`upstream-checkout/backend/genesis-core/src/api/debug.rs:333-339`, checked per instruction at `upstream-checkout/backend/genesis-core/src/api/debug.rs:970-973`), but a hit clones the machine and sets a break status the frontend pauses on (`upstream-checkout/backend/genesis-core/src/api/debug.rs:1106-1121`). Nothing exposes a cycle counter. U2. | **No.** There is no debugger in `snes-core`. | **No.** There is no debugger in `nes-core`. |
| Deterministic power-on | **Yes.** Work RAM starts zeroed (`upstream-checkout/backend/genesis-components/src/memory.rs:26`), and neither Genesis crate uses `rand`. | **No.** WRAM is filled by `rand::random` (`upstream-checkout/backend/snes-core/src/memory.rs:69`). U4. | **No.** RAM is filled by `rand::random` (`upstream-checkout/backend/nes-core/src/bus.rs:795-796`). U4. |

## Upstream proposals

These are what W2 needs from `jsgroth/jgenesis`, each offered as a
contribution rather than kept in a fork (PSIV#885). U1 to U4 are prototyped
in the local, ignored `out/upstream-0001-oracle-hooks.patch` against the
pinned revision. **Nothing has been submitted upstream.**

| # | Change | Why | Prototype |
|---|---|---|---|
| U1 | `GenesisEmulator::vdp_scanline()` and `vdp_active_scanlines()` | Lets a frontend end a frame at V-blank start, where gpgx ends `retro_run` ([frame alignment](#frame-alignment)). | yes (`genesis-core`, `genesis-components`) |
| U2 | An opt-in, non-blocking bus trace on `GenesisEmulator`: every HV-counter read as (instruction PC, value), and watched PCs with the 68000 master-clock count. It is not part of save states, and when off it costs one branch per instruction. | The HV trace that PSIV's battle RNG audit uses (`oracle/patches/README.md`, patch 0001), and the PC/cycle trace (patch 0002). | yes (`genesis-core`) |
| U3 | Borrowed work-RAM accessors: `GenesisEmulator::working_ram()`, `SnesEmulator::main_ram()`, `NesEmulator::cpu_internal_ram()`. Also a write path for SNES and NES (`--ram-patch`). | Lockstep reads RAM every frame. On Genesis this replaces a full machine clone, and SNES and NES have no path at all. | reads yes; SNES/NES writes no |
| U4 | `power_on_ram_seed: Option<u64>` in `SnesEmulatorConfig` and `NesEmulatorConfig`. `None` keeps today's OS randomness, and `Some(seed)` makes two power-ons byte-identical. | Repeatable WRAM and save states for Pendulum and `audible` ([SNES and NES boots](#snes-and-nes-boot-determinism)). | yes |
| U5 | Raw VDP register bytes on the debug state (Genesis), and raw VRAM, CGRAM, OAM and register access on SNES and NES. | The register layer of the video comparison, and the PPU half of a SNES/NES oracle. | no |
| U6 | A `license` key (GPL-3.0, in whichever form upstream intends) on every crate, through `[workspace.package]`. Today no crate manifest has one; the licence exists only as the root `LICENSE` file. | `cargo deny` reports all 23 jgenesis crates as unlicensed ([licence boundary](#licence-boundary)). Tools can only read the licence from metadata. | no (metadata only) |
| U7 | `Ram::from_rom_header` should reject a save of the wrong length instead of silently zeroing it (`upstream-checkout/backend/genesis-components/src/cartridge/external.rs:115-118`). | A dropped save looks like an empty cartridge. | no (the backend checks the length instead) |

## Frame alignment

The two cores do not end a frame at the same point.

- **Frame boundary.** jgenesis reports a rendered frame eight lines into
  V-blank, after V-int has fired (`upstream-checkout/backend/genesis-components/src/vdp.rs:1787`). gpgx's `retro_run` ends at
  the end of active display, before V-int. With jgenesis's own boundary,
  each pad reaches PSIV's V-int one frame apart on the two cores.
  `--boundary vblank` (U1) ends jgenesis's frame where gpgx does and
  presents the active display just drawn.
- **Lag frames.** Even on one boundary, the cores' CPU timing differs by a
  few cycles. A V-int sometimes lands before PSIV's main loop has finished
  on one core and after it on the other. `VInt` (`ps4.asm:549`) skips on
  `VInt_Flag`, so that core neither reads the pad nor advances
  `Main_Frame_Count` that frame. jgenesis then runs ahead in game frames:
  `Main_Frame_Count` differs by 1 from emulator frame 10 of every tape, and
  by up to 33 game frames on tape 07.
- **Game clock.** `ReadJoypads` has one caller, the tail of `VInt` at
  `CRAM_Update_Skip` (`ps4.asm:615`), and the same pass advances
  `Main_Frame_Count` (`ps4.asm:623`). So
  `record-clock` runs the tape through gpgx and records the pad each game
  frame consumed, and `tape --jgenesis-input-clock` hands jgenesis the same
  pad on the same game frame however its lag frames fall
  (`lockstep/src/clock.rs`).
- **Comparison per game frame.** The comparator pairs each core's last
  snapshot before its `Main_Frame_Count` advances, by how many times it has
  advanced (`lockstep/src/compare.rs`, `game_frames`). The HV trace tags each read with
  the game frame in progress (advances so far, plus one). A read tagged `g`
  therefore shows in RAM at comparator ordinal `g + 1`, or at `g` when the
  game frame spans a lag frame.
- **Stack.** Interrupt frames push registers at whatever instruction the
  interrupt lands on, so the 68000 stack holds different residue on two
  cores without any game-visible difference. The stack region is from the
  last mapped field below the initial SSP to the SSP: `$FFFF4712` to
  `$FFFF4FEF`, with the SSP read from the ROM vector table (`System_Stack`,
  `ps4.asm:53`). Results are reported with and without it.

## Agreement results

All runs used the upstream-proposals build, `--boundary vblank` and the
plain tick path, with the same `oracle/core/genesis_plus_gx_libretro.so`
(`Genesis Plus GX v1.7.4 2d7131c`). The reports are local evidence under
`out/final/`, which is ignored. The commands are in
[reproducing](#reproducing).

"Host" runs feed both cores the tape's pad on the same emulator frame.
"Game" runs replay gpgx's per-game-frame pads into jgenesis. Tape 28's RAM
patches are keyed to emulator frames, so it runs on the host clock only.
"24+" is tape 24 plus four lines that confirm slot 1 and wait for the save
to finish (`1 C`, `240 .`, `1 C`, `240 .`). That tape is local, kept in
`out/final/`.

### Work RAM

The game-frame columns pair each core's last snapshot before
`Main_Frame_Count` advances. "Outside stack" leaves out `$FFFF4712` to
`$FFFF4FEF`. "Named fields" are `oracle/ram_map.json` fields that ever
differed on a game-frame sample.

| Tape | Clock | Emulator frames | Lag frames jg/gx | Game frames, all RAM | Outside stack | First outside-stack | Named fields | Unmapped outside-stack pages (first ordinal) |
|---|---|---|---|---|---|---|---|---|
| 25 title | host | 688 | 108/110 | 381/578 | 242/578 | 337 | 11 (from 337) | `FFFF00xx` (337), `FFFF01xx` (337), `FFFF20xx` (337), +84 more |
| 25 title | game | 688 | 109/110 | 232/578 | 0/578 | - | 0 | none |
| 02 field walk | host | 8018 | 431/438 | 7338/7580 | 7162/7580 | 337 | 431 (from 337) | `FFFF00xx` (337), `FFFF01xx` (337), `FFFF20xx` (337), +183 more |
| 02 field walk | game | 8018 | 437/438 | 2518/7580 | 21/7580 | 2507 | 0 | `FFFFEFxx` (2507) |
| 03 NPC talk | host | 8400 | 439/441 | 7717/7959 | 7541/7959 | 337 | 430 (from 337) | `FFFF00xx` (337), `FFFF01xx` (337), `FFFF20xx` (337), +183 more |
| 03 NPC talk | game | 8400 | 440/441 | 2851/7959 | 11/7959 | 2507 | 0 | `FFFFEFxx` (2507) |
| 27 opening cutscene | host | 6938 | 431/433 | 6263/6505 | 6087/6505 | 337 | 420 (from 337) | `FFFF00xx` (337), `FFFF01xx` (337), `FFFF20xx` (337), +183 more |
| 27 opening cutscene | game | 6938 | 432/433 | 2441/6505 | 11/6505 | 2507 | 0 | `FFFFEFxx` (2507) |
| 24+ save commit | game | 7662 | 435/436 | 2587/7226 | 11/7226 | 2507 | 0 | `FFFFEFxx` (2507) |
| 25 title, save loaded | game | 688 | 111/112 | 228/576 | 0/576 | - | 0 | none |
| 07 first battle | host | 36360 | 805/1261 | 34857/35099 | 34681/35099 | 337 | 465 (from 337) | `FFFF00xx` (337), `FFFF01xx` (337), `FFFF20xx` (337), +196 more |
| 07 first battle | game | 36360 | 1251/1261 | 28724/35099 | 16340/35099 | 2507 | 186 (from 28590) | `FFFFEFxx` (2507), `FFFF50xx` (13123), `FFFF51xx` (13123), +97 more |
| 28 MeetingRika (9 patches) | host | 7738 | 485/487 | 7009/7251 | 6833/7251 | 337 | 426 (from 337) | `FFFF00xx` (337), `FFFF01xx` (337), `FFFF20xx` (337), +184 more |

- **On the host clock every tape diverges at game frame 337**, the first
  START press on the title. jgenesis samples that game frame at emulator
  frame 400 and gpgx at 416. The press lands on different game frames, and
  the runs never converge.
- **On the game clock**, no named field differs on the title, field, NPC,
  cutscene or save tapes, and no outside-stack byte differs except one.
  That byte is `$FFFFEF23`, the low byte of the word `VInt` saves as
  `VDP_Status_Reg` (`ps4.asm:552`). jgenesis has `$08` where gpgx has
  `$28`: the cores disagree on the sprite-collision flag (status bit 5;
  jgenesis builds it at `upstream-checkout/backend/genesis-components/src/vdp.rs:1194`). The only reader is the V-blank test
  on bit 3 (`ps4.asm:553`), so the difference reaches nothing.
- **The stack** differs on many game frames (for example 232 of 578 on tape
  25) and nowhere else: interrupt residue.
- **Tape 07's sound-driver pages** (`$FFFF5000` to `$FFFF52FF`) differ
  from game frame 13123. `UpdateSound` runs from every V-int, lag or not,
  through `JumpTo_UpdateSound` (`ps4.asm:633`). So the driver advances per
  emulator frame, while the comparator samples per game frame.
  A diagnostic run traced all 768 driver bytes on every emulator frame up
  to 29000, before the battle (`out/final/ctl/sound768-07.csv`, local):
  - At the same emulator frame the whole driver state matches on 607 of
    28999 frames, only 6 of them after frame 6500.
  - On 28998 of 28999 frames, every byte equals gpgx's value from 0 to 2
    emulator frames later. The whole state matches gpgx at a single shift
    on 28875: within one frame on all 6500 frames from 6500 to 13000, and
    one or two frames later from 13000 to 29000.
  - 122 of the remaining 123 frames fall in three sound-effect spans
    (emulator frames 17543 to 17600, 18973 to 18991 and 23759 to 23803).
    The game posts the effect request (`$FFFF500A`) on its own game frame,
    which lands two emulator frames apart on the two cores (17543 against
    17545) while the music runs one apart. The effect's slot (from
    `$FFFF5280`) then runs at that two-frame offset (read byte by byte for
    the first span). On every frame of all three spans, each byte matches
    gpgx at a shift of 0 to 2 frames.
  - One frame, 435 on the title, is not explained. Two music tracks' tick
    counters (`$FFFF51CE`, `$FFFF51FE`) hold a value that gpgx never shows
    at a frame end: gpgx holds them for one frame and then steps twice.
    That fits one V-int landing after gpgx's frame boundary, but this is
    not proven. The next frame is back in phase, and no game-frame sample
    sees it.

  The game-frame sample shows a difference whenever its emulator-frame
  offset (2 at game frame 13123: jgenesis frame 13782, gpgx 13784) differs
  from the driver's phase (1). That is a sampling artifact, not a
  disagreement.
- **Tape 07's battle** is where game state first differs. The first named
  fields to differ are the turn order (`turn_01` and on) and the enemy
  command targets (`ecmd0_target` to `ecmd2_target`), at game-frame sample
  28590. That is the sample right after both cores ran a cluster of
  `UpdateRNGSeed2` HV reads in game frame 28589
  ([HV counter](#hv-counter-and-battle-rng)). `RNG_Seed` itself first
  differs at 28750, once the battle has taken different turns.

### Video memories and pixels

These layers are compared per **emulator** frame. On the game clock the
cores can be a game frame or more apart at the same emulator frame, so the
CRAM, VRAM and VSRAM counts include that offset (VSRAM differs on 573
frames of tape 02 on the game clock against 17 on the host clock). The DAC
test uses only frames whose CRAM, VRAM and VSRAM are equal on both cores.
Registers are not in the test (U5).

| Tape | Clock | CRAM | VRAM | VSRAM | RGB | Ladder | VDP-equal frames | RGB differs there | Ladder differs there | Size mismatch | Save RAM equal |
|---|---|---|---|---|---|---|---|---|---|---|---|
| 25 title | host | 117/688 | 61/688 | 15/688 | 616/688 | 131/688 | 498 | 484 | 0 | 1 | True |
| 25 title | game | 70/688 | 88/688 | 16/688 | 616/688 | 108/688 | 520 | 506 | 0 | 1 | True |
| 02 field walk | host | 389/8018 | 3237/8018 | 17/8018 | 7599/8018 | 2486/8018 | 4562 | 4361 | 1 (first 1500) | 1 | True |
| 02 field walk | game | 272/8018 | 2340/8018 | 573/8018 | 7603/8018 | 2317/8018 | 5454 | 5230 | 2 (first 1500) | 1 | True |
| 03 NPC talk | host | 389/8400 | 3619/8400 | 17/8400 | 7981/8400 | 2868/8400 | 4562 | 4361 | 1 (first 1500) | 1 | True |
| 03 NPC talk | game | 272/8400 | 2285/8400 | 581/8400 | 7985/8400 | 2269/8400 | 5891 | 5667 | 2 (first 1500) | 1 | True |
| 27 opening cutscene | host | 389/6938 | 2157/6938 | 17/6938 | 6519/6938 | 1406/6938 | 4562 | 4361 | 1 (first 1500) | 1 | True |
| 27 opening cutscene | game | 272/6938 | 1950/6938 | 517/6938 | 6523/6938 | 1934/6938 | 4764 | 4540 | 2 (first 1500) | 1 | True |
| 24+ save commit | game | 272/7662 | 2044/7662 | 517/7662 | 7247/7662 | 2027/7662 | 5394 | 5170 | 2 (first 1500) | 1 | True |
| 25 title, save loaded | game | 70/688 | 88/688 | 16/688 | 616/688 | 108/688 | 520 | 506 | 0 | 1 | True |
| 07 first battle | host | 18501/36360 | 31579/36360 | 28414/36360 | 35941/36360 | 30828/36360 | 4562 | 4361 | 1 (first 1500) | 1 | True |
| 07 first battle | game | 906/36360 | 18336/36360 | 1117/36360 | 35667/36360 | 18199/36360 | 17652 | 17241 | 6 (first 1500) | 1 | True |
| 28 MeetingRika (9 patches) | host | 389/7738 | 2260/7738 | 17/7738 | 7298/7738 | 1500/7738 | 5259 | 5037 | 1 (first 1500) | 1 | True |

- **The DAC is the whole RGB difference.** jgenesis draws its non-linear
  ladder (0, 52, 87, 116, 144, 172, 206, 255 per channel). gpgx expands
  RGB565: 0, 33, 66, 99, 140, 173, 206, 239 for red and blue, and 0, 32, 69,
  101, 138, 170, 207, 239 for green. On frames with equal video memory,
  RGB differs on 96 to 98% (for example 5230 of 5454 on tape 02), while
  ladder levels match on all of them except the frames below. No pixel on
  either core falls off its ladder in any run. Pixel parity between these
  cores has to be judged at ladder level, never on raw RGB.
- **Frames with equal video memory but different pixels.** On the game
  clock: emulator frames 1500 (178 pixels) and 2380 (14) on every tape
  that reaches them, plus 8920 (119), 9208 (169), 9592 (159) and 10104
  (37) on tape 07. On the host clock: frame 1500 only (4 pixels). Every
  one was dumped (`--dump-ram`) and inspected, and every difference sits in
  the dialogue window's text rows (187 to 198): a glyph, or part of one,
  drawn on one core and not yet on the other.
  - On frame 1500 of tape 02 (game clock) the window shows a line of text
    on gpgx and is still empty on jgenesis (178 pixels, rows 187 to 196).
  - Both cores end that frame with equal VRAM, and jgenesis shows the same
    text one frame later.

  The game writes text tiles during active display, and the write lands on
  opposite sides of the beam on the two cores. This is a timing race within
  the frame, not a memory or DAC difference.
- **Frame 1** differs in size (jgenesis 256x224, gpgx 256x192) and is
  counted as a pixel difference on both layers. That is why every run's
  first pixel difference is frame 1.

### HV counter and battle RNG

Tape 07, game clock. gpgx traces through patch 0001, jgenesis through U2.

| | gpgx | jgenesis |
|---|---|---|
| HV reads | 136 | 153 |
| ...at `UpdateRNGSeed2`'s read (ROM `$04239E`) | 136 | 153 |
| First reads (game frame: value) | 23932: `293E`, 23950: `1426` | 23932: `2B40`, 23950: `152C` |

- Every HV read on this tape is `UpdateRNGSeed2`'s (`ps4.asm:86097`).
- **Paired by sequence**: of 136 pairs, 53 fall in the same game frame on
  both cores (the first 52, then one later coincidence), and **none has
  equal values**. Within a game frame the deltas
  (jgenesis minus gpgx) spread over H -3 to +2 and V -156 to +201, with 43
  distinct deltas. There is no constant offset to calibrate away.
- **The two pre-battle reads** (game frames 23932 and 23950, as the patrol
  starts) change nothing in RAM. Between game frames 13123 and 28590, no
  named field and no page outside the sound driver's starts to differ.
- **The battle reads** start with a burst in game frame 28589 on both
  cores. The first game-state divergence follows at sample 28590. The tracer labels a read with the game frame in progress, and the
  comparator samples the state that frame leaves, so a read's effect shows
  one ordinal later ([frame alignment](#frame-alignment)). That is a direct
  alignment: the HV values are the first cause.
- From the 53rd pair on, the reads drift into different game frames
  (jgenesis 28749, gpgx 28815). The battles have taken different turns by
  then, and jgenesis ends with 17 more reads.

This confirms the known risk in the plan: two emulators do not agree on the
HV counter at the instruction level. Neither is ground truth.

### Save RAM

| Check | Result |
|---|---|
| Save RAM equal at the end of every run (host and game clock) | yes, all 13 tape runs above |
| Tape 24+ commits a save: jgenesis's and gpgx's packed saves | byte-identical, 8192 bytes |
| That save loaded into both cores (`--load-sram`), tape 25 on the game clock | 0 of 576 game frames differ outside the stack; no named field differs; save RAM is equal at the end and unchanged |
| The game saw the save | from emulator frame 641 the title opens window 3 with the save and window 4 (`Title_NoSavedData`) without it, on both cores |
| A 16384-byte (unpacked span) save | refused by jgenesis and by gpgx with `save RAM is 16384 bytes; the header's $200001-$203FFF (Odd lanes) wants 8192` |
| A 4096-byte save | refused the same way |

The cartridge declares RAM on odd addresses at `$200001` to `$203FFF`. jgenesis
keeps it packed (8192 bytes), while gpgx exposes the 16384-byte span. The
kit's packed form is what made the two saves comparable and portable.

### Controls

| Control | Result |
|---|---|
| Tracing on (`--hv`) against off, tape 25 host clock, frame 688 | jgenesis RAM, jgenesis frame and gpgx RAM identical (`b6cf8878...`, `d57db114...`, `13d0ddd6...`) |
| `--tick debug` against `--tick plain`, same run | identical, same three hashes |
| PC trace positive control: `--pc-watch 524` (`VInt`, the ROM's V-int vector at `$78`) | one hit on each of 680 frames and none on the other 8: once per V-interrupt |
| `--ram-patch` | all 9 tape-28 patches applied to both cores through the same seam. Agreement after them is not measurable on the host clock (above). |

## SNES and NES boot determinism

`lockstep boot` powers a cartridge on, runs it with no input, and hashes the
last frame, work RAM and a save state. Each configuration ran twice.

Cartridges: Chrono Trigger (USA), 600 frames in `snes-core` (Pendulum's
oracle), and Tecmo Super Bowl (USA), 1500 frames in `nes-core`
(`audible`'s). The frames were inspected locally: Chrono Trigger's intro
(16 colours) and Tecmo's stadium intro (15 colours), not blank.

| Cartridge | Build | Power-on RAM | Frame (both runs) | WRAM | Save state |
|---|---|---|---|---|---|
| Chrono Trigger, 256x224 | plain | OS random (pristine) | equal `2e465819...` | typed error: `SNES work RAM (needs upstream change U3)` | **differs** (`12ace7b4...` / `46fb3e4b...`) |
| Chrono Trigger | proposals | OS random | equal `2e465819...` | **differs** in 41118 of 131072 bytes (offsets `$0508` to `$1FFFF`) | **differs** |
| Chrono Trigger | proposals | `--ram-seed 1` (U4) | equal `2e465819f3ad16f3b517cb6f4958c64873080a4a534de8b3742472090aa5b2ee` | **equal** `9f23f77f2e28198e1e7d9d051263758ac1da77d29fa3f6141200e0ae86c4a2d2` | **equal** `492be415b86bfeae895af1bb22749689302f655ef6c3986e82f5454861d01c3a` |
| Chrono Trigger | plain | `--ram-seed 1` | refused: `seeded power-on RAM (needs upstream change U4)` | | |
| Tecmo Super Bowl, 256x240 | plain | OS random | equal `779bf5bf...` | typed error: `NES work RAM (needs upstream change U3)` | equal `57da3811...` |
| Tecmo Super Bowl | proposals | OS random | equal `779bf5bf...` | equal `e79060d5...` | equal `e40d3b05...` |
| Tecmo Super Bowl | proposals | `--ram-seed 1` | equal `779bf5bfb3c5f6264af20c382ebbf1e8ba79e46a23a47c73759e9fa45bb482aa` | equal `e79060d5f1a4f0254e838a737a95ccc1e4943a1583aeae02c407fc8a773a9435` | equal `93ff3b486df749acbaa02296c20e1cba34c32f5672a6663a51757ffa625580f5` |

- **Chrono Trigger** has not written about a third of its 128 KiB WRAM by
  frame 600: two unseeded runs differ in 41118 bytes. So without U4 neither
  WRAM nor a save state repeats. The frame does
  repeat. With a seed, all three are byte-identical, which is the
  real-cartridge WRAM and frame capture Pendulum needs.
- **Tecmo Super Bowl** overwrites all 2 KiB of RAM by frame 1500, so even
  unseeded runs repeat. The seed matters for earlier frames and for state
  hashes. The save state includes the emulator config (`NesEmulator::config`,
  `upstream-checkout/backend/nes-core/src/api.rs:96`), so seeded, unseeded and plain-build
  states hash differently even though the RAM is identical.
- Speed in these runs, measured alongside other jobs: Chrono Trigger 600
  frames in 6.2 to 8.1 s, Tecmo 1500 frames in 22.8 to 24.9 s.

## Speed

`lockstep bench` runs one tape through one backend and captures nothing
except the final RAM and frame hashes. Each configuration ran on its own,
one after another (`heavy`), on an i7-8700 with a 1-minute load of 2.1 to
5.2 from other work. The release profile was used. Tape 25 ran three times
and tape 07 twice; ranges are min to max.

| Backend | Tick | Boundary | Build | Tape 25 (688 frames) | Tape 07 (36360 frames) |
|---|---|---|---|---|---|
| gpgx (libretro) | | `retro_run` | either | 1672 to 1754 fps (0.39 to 0.41 s) | 1636 to 1654 fps (22.0 to 22.2 s) |
| jgenesis | plain | rendered | plain | 236 to 317 fps (2.17 to 2.91 s) | 286 to 290 fps (125.3 to 127.3 s) |
| jgenesis | debug (`debug_tick` on every instruction) | rendered | plain | 283 to 307 fps (2.24 to 2.43 s) | 259 to 273 fps (133.1 to 140.6 s) |
| jgenesis | plain | V-blank (U1) | proposals | 287 to 311 fps (2.21 to 2.39 s) | 263 to 281 fps (129.2 to 138.0 s) |

- **jgenesis is about 5.7 times slower than gpgx** (290 against 1654 fps
  on tape 07), and still about 4.8 times real time. A full tape 07 takes
  about two minutes per jgenesis run.
- **The debug tick costs about 6%** on tape 07 (273 against 290 fps) and is
  within noise on tape 25. Plain and debug runs end with identical work RAM
  and frame hashes on both tapes (25: `f7b3bd7a...`, `a6fed0e3...`; 07:
  `269c43b0...`, `b7735c31...`). The V-blank runs end the last frame at a
  different point, so their work-RAM hash differs on both tapes, and their
  frame hash on tape 07, as expected.
- **The proposals build** (HV and PC trace compiled in but off, V-blank
  boundary) is 3% slower on tape 07 (281 against 290 fps at best). On tape
  25 it is within the run-to-run spread.
- **Lockstep is slower than either core.** Every frame it reads work RAM,
  video memory and pixels from both cores. On the proposals build, jgenesis's
  work RAM is a borrowed slice (U3), but VRAM, CRAM and VSRAM still come
  from the full snapshot that clones the machine.
  In the sweep, with four jobs in parallel and the HV trace on, tape 07 on
  the game clock took 370 s. That splits into 233 s stepping jgenesis,
  37 s stepping gpgx and 100 s capturing and comparing.

## Licence boundary

[`rust/deny.toml`](../../rust/deny.toml) allows only the licences the
shipped graph uses (nothing copyleft beyond MPL-2.0), rejects crates without
a licence, and allows no git sources. A jgenesis crate therefore fails three
ways. cargo-deny 0.19.6 (`nix shell nixpkgs#cargo-deny`), `--offline`:

| Workspace | Command | Result |
|---|---|---|
| `rust/` (shipped) | `cargo deny check licenses sources` | **pass**: `licenses ok, sources ok` |
| `oracle/jgenesis-spike/` | `cargo deny check --config ../../rust/deny.toml licenses sources` | **fail**, exit 12: `licenses FAILED, sources FAILED` |

The spike's failures are the intended ones:

- `rejected` GPL-3.0-only: `backend-jgenesis` and `lockstep`.
- `unlicensed`: all 23 jgenesis crates (U6).
- `source-not-allowed` (git): the same 23 crates.
- Three incidental `rejected` BSD licences that jgenesis pulls in (`chd`,
  `zstd-safe`, `zstd-sys`). The shipped graph has no BSD crate, so BSD is
  not on the allowlist.

If a shipped crate ever depended on `backend-jgenesis`, or on jgenesis
directly, the same failures would land in `rust/`. cargo-deny sees Cargo's
graph only: `psiv-sound` compiles C from the Genesis Plus GX checkout in a
build script, which this check cannot see (PSIV#885, "psiv-sound coupling").

## What the seam leaves open

`oracle-kit` is a design probe, not W2's API:

- **Per-console pads and video state** are associated types. A DOS-family
  backend (A Final Unity) has keyboard and mouse input, no fixed frame and no
  VDP. `run_frame` would need a host-time or retrace boundary, and the video
  capability would be a framebuffer plus VGA palette.
- **Frame boundary** is per backend, as the
  [frame alignment](#frame-alignment) section shows. W2 should make it a
  named, tested property of each backend, not an assumption.
- **Game clock** is PSIV-specific here: `Main_Frame_Count` and the
  `ReadJoypads` path. Each game supplies its own counter, the way each game
  keeps its own RAM map.
- **Save RAM's canonical form** is per console. The Genesis packed form is
  defined; SNES and NES pass bytes through.
- **One libretro instance per process**, because libretro keeps callbacks in
  globals. A jgenesis backend has no such limit.

## Recommendation for W2

**Build W2 as `kit-oracle` plus `backend-jgenesis`, on this spike's seam.**

1. **`kit-oracle`** (MIT, no emulator dependency) takes `oracle-kit`'s
   shape: one required `EmulatorBackend`, optional capability traits, typed
   refusals for what a backend lacks, and per-console types. Its runner
   carries what E7 showed is needed for two emulators to agree at all:
   - **Input by game frame.** Each game supplies its frame counter
     (PSIV: `Main_Frame_Count`), and pads are replayed by it. On the host
     clock every PSIV tape diverges at the first button press.
   - **Comparison by game frame**, with per-game masks for regions that are
     legitimately different (the 68000 stack). The sound driver gets its
     own clock as well. Video memories and pixels should be sampled by game
     frame too; this spike compares them per emulator frame.
   - **Pixels at DAC-ladder level** across backends; raw RGB only within one
     backend.
   - **A canonical save-RAM form per console** (Genesis: packed lanes).
   - **RAM patches keyed by game frame**, so fixture tapes like 28 work with
     the game clock.
2. **`backend-jgenesis`** (GPL-3.0, dev-only) runs in its own workspace
   behind `cargo deny`, as here, for Genesis, SNES and NES. W2 needs U1 to
   U4 merged upstream, and U6 should go with them:
   - **U1**: without it, `tape` cannot run on PSIV, because jgenesis's own
     frame boundary puts two V-ints in one frame at emulator frame 15.
   - **U2**: traces.
   - **U3**: SNES and NES work RAM, and a borrowed Genesis read instead
     of a full machine clone every frame.
   - **U4**: SNES and NES determinism.
3. **gpgx (`backend-libretro`) stays** while W2 lands. It is the seam's
   second implementation and the source of every existing piece of evidence.

The acceptance bar in the plan cannot be met as written. "Reproduce gpgx's
hash-pinned frames and RAM fixtures byte-for-byte" fails for any second
emulator, for reasons that are not bugs:
- the DAC differs on 96 to 98% of frames with equal video memory;
- lag frames shift every emulator-frame-keyed RAM fixture.

E7 measured a bar that jgenesis does meet:
- RAM outside the stack equal per game frame;
- ladder-level pixels equal on frames with equal video memory, apart from
  explained beam races;
- save RAM byte-identical.

W2 should adopt that bar explicitly.

### Owner decision needed: PSIV battle HV traces

The two cores never agree on the HV counter: 0 of 136 paired
`UpdateRNGSeed2` reads, with no constant offset. So battle rolls diverge in
the first battle frame that reads it, and nothing here shows which core
matches hardware. The options:

- **(a) gpgx keeps capturing battle HV traces and battle fixtures** (dev-only,
  as today). jgenesis runs lockstep and pixels everywhere else, and runs
  battle tapes only up to the first HV read. **Recommended**: it is the
  plan's fallback, and nothing here favours jgenesis's values.
- **(b) jgenesis becomes the HV reference** for new captures, and gpgx
  retires.
- **(c) Measure real hardware** to settle which core is right, before
  choosing between (a) and (b).

Under every option, existing pinned fixtures
(`rust/psiv-core/src/battle/replay_fixtures/`, oracle receipts and captures)
stay untouched as evidence and are never re-pinned to pass. The same
question, with less at stake, applies to the sprite-collision bit in
`$FFFFEF23`.

## Reproducing

Everything runs from `oracle/jgenesis-spike/`, with the upstream-proposals
binary at `target/upstream/release/lockstep` (`L` below) and the oracle
core at `oracle/core/genesis_plus_gx_libretro.so` (`CORE`). Outputs go
under `out/`, which is ignored, because they are derived from the ROM.

```sh
common=(--rom "$ROM" --core "$CORE" --map ../ram_map.json --boundary vblank --hv)
# Game clock: record gpgx's pad per game frame, then replay it into jgenesis.
$L record-clock --tape ../tapes/07_first_battle.tape --rom "$ROM" --core "$CORE" --out out/clock-07.bin
$L tape --tape ../tapes/07_first_battle.tape "${common[@]}" --jgenesis-input-clock out/clock-07.bin --out out/gc-07.json
# Host clock, with tape 28's fixture patches (tools/certify.py, TAPE_28):
$L tape --tape ../tapes/28_meeting_rika_retail_probe.tape "${common[@]}" --out out/tape-28.json \
  --ram-patch 7000:FFFFEC28:00AC --ram-patch 7000:FFFFEC2A:0000 --ram-patch 7000:FFFFEC4E:02 \
  --ram-patch 7000:FFFFEF00:0008 --ram-patch 7000:FFFFF406:01F0 --ram-patch 7000:FFFFF408:01A0 \
  --ram-patch 7000:FFFFF40A:00010203 --ram-patch 7200:FFFFECA8:8007 --ram-patch 7200:FFFFEF00:000C
# Save RAM: --write-sram-dir on the save tape, then --load-sram on both record-clock and tape.
# Controls: --pc-watch 524; --tick debug; --dump-ram <frame>:<path> writes both cores' RAM and frame.
$L bench --backend jgenesis --tick plain --tape ../tapes/25_title_boot.tape --rom "$ROM" --core "$CORE"
$L boot --console snes --rom "$CHRONO_TRIGGER" --frames 600 --ram-seed 1 --out out/boot-snes
$L boot --console nes --rom "$TECMO_SUPER_BOWL" --frames 1500 --ram-seed 1 --out out/boot-nes
```
