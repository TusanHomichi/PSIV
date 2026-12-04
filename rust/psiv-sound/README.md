# PSIV sound runtime

This crate is the live product path for the hybrid sound plan in
`docs/sound/SOUND_DRIVER.md`. It deliberately does not read JSON or ROM bytes:
`psiv-data::sound` loads the `runtime-pack/sound/` records and the Godot audio
bridge maps them into `SoundSequence`:

- `SoundSequence.id` is the dispatched PSIV sound ID (`$81..$FA`), and
  `tempo` is the scheduler tempo byte.
- `fm_voices` contains the resolved 25-byte local voice records as
  `FmVoice::from_bytes` values.
- `psg_envelopes` contains the byte-exact retail envelope streams: steps below
  `$80` and the control bytes `$80..$83`.
- Each `SoundTrack` carries its raw command bytes, kind, optional resolved
  channel, and channel-local initial metadata. Channels are logical: FM
  `0..=5` and PSG `0..=2`, with `3` the noise channel `cfF3_PSGNoise` moves a
  PSG track to. A music song's DAC track is FM 6 (logical `5`) marked
  `dac()`. `fm_auto`/`psg_auto` leave allocation to the runtime's
  six-FM/three-PSG channel pools.

The stable comparison surface is `SoundMachine::take_register_log()`. Fixture
tests compare the ordered `(tick, chip, port, register, value)` writes. Future
oracle captures can replace expected vectors without changing the extraction
interface or renderer.

Tracing is opt-in: build the machine with `SoundMachine::with_register_trace()`.
`SoundMachine::new()`, the live game's machine, records nothing, and
`take_register_log()` on it panics instead of returning an empty trace that two
runs would compare equal. A DAC sample alone writes YM `$2A` about 21,000 times
a second, so an always-on trace grew without bound for the life of the process
(#92). Tracing never changes the PCM; `trace_tests.rs` checks that.

## YM core decision

`build.rs` compiles the repository's existing Nuked OPN2 translation unit at
`oracle/gpgx-src/core/sound/ym3438.c` with YM2612 mode enabled. A small C
wrapper hides the large chip state, converts register writes to the OPN2
address/data port protocol, clocks the 24 internal cycles per native 53.267
kHz chip sample, and linearly resamples that stream to the requested 44.1 kHz
output. This is cleaner and safer than a partial Rust rewrite of the
accuracy-critical envelope/phase core, and it keeps the oracle's existing
source and license provenance in one place. The source's LGPL notice remains
authoritative for any distributable build. Nuked keeps the chip type in a
process-wide global, so `Ym2612::new` sets it once through a `std::sync::Once`
rather than on every construction, which raced between threads.

The SN76489 is implemented directly in `psg.rs`: latch/data writes, three
tone counters, attenuation, noise control, and the 15-bit LFSR are all native
Rust. Its model is intentionally an independently oracle-checkable seam.

## Interpreter boundary

The interpreter follows `reference/ps4disasm/sound/ps4.sound_driver.asm`
opcode by opcode, and the comments cite its labels. The modules split along
the driver's own seams:

- `driver.rs`: dispatch, the tempo scheduler, channel allocation and
  release, and the per-track update (`UpdateDACTrack`, `UpdateFMTrack`,
  `UpdatePSGTrack`).
- `commands.rs`: the coordination flags `E0..FF`, including the relative
  branches (`cfF6_GoTo` and friends count from the displacement's second byte).
- `driver_output.rs`: every chip write (`WriteFMI`, `WriteFMMain`,
  `SendFMIns`, `RefreshFMVol`, the frequency tables). A YM write is either a
  port-0 global or a channel-0 base offset to the track's channel, so a
  register cannot be offset twice.
- `dac.rs`: the Z80 DAC driver (`ps4.dac_driver.asm`) behind its `$1F00`
  mailbox. `E3` must enable it before a request starts; a positive `E3`
  writes the sample bytes raw at the pitch's rate, a negative one scales them
  by the `FC` volume. Every DAC-track note re-sends the saved sound.

Malformed lengths, jumps, stack use, channels, voices, envelopes and FM3
selectors surface as `SequenceError`; a song or effect that fails to build
is reported through `SoundMachine::last_error()`. Deliberate differences from
the cartridge are in
[the source notes](../../docs/source-notes/README.md#other-recorded-deviations).

Not ported yet: suppressed music tracks pause instead of running silently
under a sound effect; the pan animation `FF 00` is parsed but not run;
`DoModulation` and the modulation envelopes are not ported; the PSG volume
envelope accumulates into the track volume instead of applying per note;
volume changes saturate instead of wrapping; the fade-out is not retail's;
and a second DAC track is refused.
