# `Event_DeVarsDefeated`

- **Retail bytes:** `$07175A..$071821` inclusive, 200 bytes.
- **Pointer:** `EventPtrs[$64]`; event `$0064`.
- **Trigger:** `RunEventsJmpTbl[$4B]`, DeVars `$D4` set and defeat `$E5`
  clear.
- **Data:** `dezo_endgame.rs`, `DE_VARS_DEFEATED` (12 ops).

## Clone audit

The retail `grand_cross=0` EventPtrs body is selected; Grand Cross-only code is
excluded. ROM range: `$07175A..$071822` exclusive end.

## Retail transcription

| Ops | ROM offsets | Retail primitive / literal | Scene record |
|---:|---|---|---|
| 0-1 | `$07175A..$07176F` | dialogue `$04`, `trap #1` 64 words (`Live` -> `Saved`) | `standard(4)`, `SAVE_PALETTE` |
| 2-5 | `$071770..$0717CB` | two 40-frame `Pal_IncreaseTone` VInt-only loops: `$071772` holds lines 0–1 at `*(Map_Palettes_Addr)` and line 2 at `Pal_Init_Line_3`; `$0717A8` holds line 2 only while lines 0–1 brighten to white | two `PaletteIncreaseTone(40)` + `WaitFrames(40)` |
| 6-8 | `$0717CC..$071805` | guardian clears/chest setup metadata, `DoMainUpdatesLoop(9)` (10 frames, `$0717F8`), `SFXID_BarrierBroken` (`$E6`, `$0717FE`) | `ObjectAnimation`, `WaitMainUpdates(10)`, `PlaySound(0xE6)` |
| 9-11 | `$071806..$071821` | 40-frame `loc_58666` VInt-only restore (`$071808`), set DeVars defeated `$E5` | `PaletteRestoreTone(40)` + `WaitFrames(40)`, `SetFlag($E5)` |

## Fixed fades

The US-image fixed-fade census finds no calls to Init, In or Out in this
range. Runtime regression (`suites/palette/fixed_aftermaths.rs`) verifies the
full 40+40+10+40 retail tone/restore clock, brightening to white rather than
fading to black, restoration to the map's field palette, setting only `$E5`,
and detection of a restored spurious `FadeOut`.
