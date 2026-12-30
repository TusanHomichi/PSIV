# `Event_SaLewsDefeated`

- **Retail bytes:** `$071822..$0718E5` inclusive, 196 bytes.
- **Pointer:** `EventPtrs[$65]`; event `$0065`.
- **Trigger:** `RunEventsJmpTbl[$4C]`, Sa Lews `$D2` set and defeat `$E6`
  clear.
- **Data:** `dezo_endgame.rs`, `SA_LEWS_DEFEATED` (12 ops).

## Clone audit

Retail `grand_cross=0` selects the body; the Grand Cross alternative is
excluded. ROM range: `$071822..$0718E6` exclusive end.

## Retail transcription

| Ops | ROM offsets | Retail primitive / literal | Scene record |
|---:|---|---|---|
| 0-1 | `$071822..$071837` | dialogue `$02`, `trap #1` 64 words (`Live` -> `Saved`) | `standard(2)`, `SAVE_PALETTE` |
| 2-5 | `$071838..$071893` | two 40-frame `Pal_IncreaseTone` VInt-only loops: `$07183A` holds lines 0–1 at `*(Map_Palettes_Addr)` and line 2 at `Pal_Init_Line_3`; `$071870` holds line 2 only while lines 0–1 brighten to white | two `PaletteIncreaseTone(40)` + `WaitFrames(40)` |
| 6-8 | `$071894..$0718C9` | guardian clears/chest setup metadata, `DoMainUpdatesLoop(9)` (10 frames, `$0718BC`), `SFXID_BarrierBroken` (`$E6`, `$0718C2`) | `ObjectAnimation`, `WaitMainUpdates(10)`, `PlaySound(0xE6)` |
| 9-11 | `$0718CA..$0718E5` | 40-frame `loc_58666` VInt-only restore (`$0718CC`), set Sa Lews defeated `$E6` | `PaletteRestoreTone(40)` + `WaitFrames(40)`, `SetFlag($E6)` |

## Fixed fades

The US-image fixed-fade census finds no calls to Init, In or Out in this
range. Runtime regression (`suites/palette/fixed_aftermaths.rs`) verifies the
full 40+40+10+40 retail tone/restore clock, brightening to white rather than
fading to black, restoration to the map's field palette, setting only `$E6`,
and detection of a restored spurious `FadeOut`.
