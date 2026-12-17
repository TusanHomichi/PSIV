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
runs would compare equal. A DAC sample alone writes YM `$2A` up to about 10,000
times a second, so an always-on trace grew without bound for the life of the process
(#92). Tracing never changes the PCM; `trace_tests.rs` checks that.

## FM and PSG core decisions

PSIV depends on the standalone [`opn2`](https://github.com/TusanHomichi/opn2)
and [`sn76489`](https://github.com/TusanHomichi/sn76489) crates from crates.io in
the [workspace manifest](../Cargo.toml). Both model their chips using public
hardware documentation in safe Rust. `fm.rs` holds one `opn2::Opn2` in its
discrete YM2612 mode, writing registers by bank and number on native 53.267 kHz
sample boundaries and rendering through `opn2`'s exact linear resampler at
44.1 kHz; `FM_GAIN` (`33/16`) keeps the loudness of the C core it replaced,
clamped to signed 16-bit full scale. `psg.rs` holds one `sn76489::Sn76489` in
its Sega VDP mode (`ChipVariant::SegaVdp`), using the 16-bit XOR LFSR, period-0
constant-high behavior, and 16-tap Blackman-windowed-sinc BLEP resampling;
`PSG_GAIN` (`4 × 0.18 / π`) preserves the previous FM/PSG loudness balance.
`tests/fm_pcm.rs` and `tests/psg_pcm.rs` pin synthetic FM and PSG output bit
for bit, and the cutover notes are in
[the source notes](../../docs/source-notes/README.md#other-recorded-deviations).
Each machine owns its chips outright, so no state is shared between threads.

## Interpreter boundary

The interpreter follows `reference/ps4disasm/sound/ps4.sound_driver.asm`
opcode by opcode, and the comments cite its labels. The modules split along
the driver's own seams:

- `driver.rs`: dispatch, `DoTempo`, channel allocation and release, and
  the per-track update (`UpdateDACTrack`, `UpdateFMTrack`, `UpdatePSGTrack`).
  A music track whose channel an effect holds keeps running with its writes
  dropped, as retail's suppress bit does.
- `commands.rs`: the coordination flags `E0..FF`, including the relative
  branches (`cfF6_GoTo` and friends count from the displacement's second byte).
- `driver_output.rs`: every chip write (`WriteFMI`, `WriteFMMain`,
  `SendFMIns`, `RefreshFMVol`, the frequency tables, and the PSG volume path
  `DoPSGNoteOn`/`DoVolumeEnv`/`SendPSGVol`). A YM write is either a
  port-0 global or a channel-0 base offset to the track's channel, so a
  register cannot be offset twice.
- `dac.rs`: the Z80 DAC driver (`ps4.dac_driver.asm`) behind its `$1F00`
  mailbox. `E3` must enable it before a request starts; a positive `E3`
  writes the sample bytes raw at the pitch's rate, a negative one scales them
  by the `FC` volume. Every DAC-track note re-sends the saved sound.

Malformed lengths, jumps, stack use, channels, voices, envelopes and FM3
selectors surface as `SequenceError`; a song or effect that fails to build
is reported through `SoundMachine::last_error()`. The differences from the
cartridge that remain (modulation, the pan animation, the fade-out, special
effects, and the guarded paths) are in
[the source notes](../../docs/source-notes/README.md#other-recorded-deviations),
and [#851](https://github.com/TusanHomichi/PSIV/issues/851) owns the unported
ones.
